//! Classic (non-fragmented) sinf2 metadata parsing and key/IV derivation.
//!
//! Rust port of the lifted pure-Python FairPlay Classic VMs from
//! hiro/classic.py (AGPL-3.0, reimplemented). The VMs require an explicit
//! per-account 384-byte media seed; callers supply it from their state store.

use std::collections::BTreeMap;

use crate::classic_tables::*;
use crate::error::{Error, Result};

pub const MEDIA_SEED_SIZE: usize = 384;
pub const MEDIA_SLOT_SIZE: usize = 512;

const IV_TAG: [u8; 2] = [0x04, 0x10];
const SINF_BLOCK_TAG: [u8; 4] = [0x04, 0x82, 0x01, 0x5c];
const PKCS7_DATA_OID: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01];
const TT_TEXT: u32 = 0x23;
const TT_AUDIO: u32 = 0x24;
const TT_VIDEO: u32 = 0x25;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackKeyMaterial {
    pub track_id: i32,
    pub track: String,
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub steps: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sinf2DerMetadata {
    pub is_pkcs7: bool,
    pub fourcc: Option<Vec<u8>>,
    pub user_id: Option<u64>,
    pub iv: Option<[u8; 16]>,
}

fn slot_seed(seed: &[u8]) -> Result<[u8; MEDIA_SLOT_SIZE]> {
    if seed.len() != MEDIA_SEED_SIZE && seed.len() != MEDIA_SLOT_SIZE {
        return Err(Error::new(format!(
            "media d80 seed must be {MEDIA_SEED_SIZE} bytes, got {}",
            seed.len()
        )));
    }
    let mut out = [0u8; MEDIA_SLOT_SIZE];
    out[..MEDIA_SEED_SIZE].copy_from_slice(&seed[..MEDIA_SEED_SIZE]);
    Ok(out)
}

// ---- AES-128 algebraic helpers ----

fn xtime(a: u8) -> u8 {
    if a & 0x80 != 0 {
        (a << 1) ^ 0x1b
    } else {
        a << 1
    }
}

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    r
}

fn mc_word(w: u32) -> u32 {
    let b = w.to_be_bytes();
    let (b0, b1, b2, b3) = (b[0], b[1], b[2], b[3]);
    u32::from_be_bytes([
        gmul(b0, 2) ^ gmul(b1, 3) ^ b2 ^ b3,
        b0 ^ gmul(b1, 2) ^ gmul(b2, 3) ^ b3,
        b0 ^ b1 ^ gmul(b2, 2) ^ gmul(b3, 3),
        gmul(b0, 3) ^ b1 ^ b2 ^ gmul(b3, 2),
    ])
}

fn imc_word(w: u32) -> u32 {
    let b = w.to_be_bytes();
    let (b0, b1, b2, b3) = (b[0], b[1], b[2], b[3]);
    u32::from_be_bytes([
        gmul(b0, 14) ^ gmul(b1, 11) ^ gmul(b2, 13) ^ gmul(b3, 9),
        gmul(b0, 9) ^ gmul(b1, 14) ^ gmul(b2, 11) ^ gmul(b3, 13),
        gmul(b0, 13) ^ gmul(b1, 9) ^ gmul(b2, 14) ^ gmul(b3, 11),
        gmul(b0, 11) ^ gmul(b1, 13) ^ gmul(b2, 9) ^ gmul(b3, 14),
    ])
}

fn aes128_expand(key: &[u8; 16]) -> [[u32; 4]; 11] {
    let mut w = [0u32; 44];
    for i in 0..4 {
        w[i] = u32::from_be_bytes(key[4 * i..4 * i + 4].try_into().unwrap());
    }
    for i in 4..44 {
        let mut t = w[i - 1];
        if i % 4 == 0 {
            t = t.rotate_right(8);
            let b = t.to_be_bytes();
            let mut sub = [0u8; 4];
            for j in 0..4 {
                sub[j] = SBOX[b[j] as usize];
            }
            t = u32::from_be_bytes(sub) ^ ((RCON[i / 4 - 1] as u32) << 24);
        }
        w[i] = w[i - 4] ^ t;
    }
    let mut out = [[0u32; 4]; 11];
    for r in 0..11 {
        out[r].copy_from_slice(&w[4 * r..4 * r + 4]);
    }
    out
}

fn aes128_eq_dec_schedule(key: &[u8; 16]) -> [[u32; 4]; 11] {
    let mut rk = aes128_expand(key);
    for row in rk.iter_mut().take(10).skip(1) {
        for word in row.iter_mut() {
            *word = imc_word(*word);
        }
    }
    rk
}

fn bswap32(w: u32) -> u32 {
    w.swap_bytes()
}

fn mat8_apply(cols: &[u8; 8], x: u8) -> u8 {
    let mut out = 0u8;
    for (i, col) in cols.iter().enumerate() {
        if (x >> i) & 1 != 0 {
            out ^= *col;
        }
    }
    out
}

fn apply_uniform8(cols: &[u8; 8], w: u32) -> u32 {
    let b = w.to_be_bytes();
    u32::from_be_bytes([
        mat8_apply(cols, b[0]),
        mat8_apply(cols, b[1]),
        mat8_apply(cols, b[2]),
        mat8_apply(cols, b[3]),
    ])
}

fn apply_diag8(mats_by_shift: &[[u8; 8]; 4], w: u32) -> u32 {
    let b = w.to_be_bytes();
    u32::from_be_bytes([
        mat8_apply(&mats_by_shift[3], b[0]),
        mat8_apply(&mats_by_shift[2], b[1]),
        mat8_apply(&mats_by_shift[1], b[2]),
        mat8_apply(&mats_by_shift[0], b[3]),
    ])
}

// ---- sinf2 parsing ----

fn read_der_tlv(data: &[u8], pos: usize, end: usize) -> Option<(u8, usize, usize, usize)> {
    if pos + 2 > end {
        return None;
    }
    let tag = data[pos];
    let lb = data[pos + 1];
    let mut off = pos + 2;
    let length: usize;
    if lb < 0x80 {
        length = lb as usize;
    } else {
        let n = (lb & 0x7f) as usize;
        if n == 0 || n > 4 || off + n > end {
            return None;
        }
        let mut value = 0usize;
        for byte in &data[off..off + n] {
            value = (value << 8) | (*byte as usize);
        }
        length = value;
        off += n;
    }
    let val_end = off.checked_add(length)?;
    if val_end > end {
        return None;
    }
    Some((tag, off, val_end, val_end))
}

fn iter_der_children(data: &[u8], start: usize, end: usize) -> Vec<(u8, usize, usize)> {
    let mut items = Vec::new();
    let mut pos = start;
    while pos < end {
        let Some((tag, vs, ve, next)) = read_der_tlv(data, pos, end) else {
            return Vec::new();
        };
        items.push((tag, vs, ve));
        pos = next;
    }
    items
}

fn be_uint(bytes: &[u8]) -> u128 {
    bytes.iter().fold(0u128, |acc, b| (acc << 8) | (*b as u128))
}

pub fn parse_sinf2_der_metadata(data: &[u8]) -> Sinf2DerMetadata {
    let mut der_start = 0usize;
    if data.len() >= 26 && &data[4..8] == b"UUID" && data[24] == 0x30 {
        der_start = 24;
    } else if data.is_empty() || data[0] != 0x30 {
        return Sinf2DerMetadata {
            is_pkcs7: false,
            fourcc: None,
            user_id: None,
            iv: None,
        };
    }
    let Some(outer) = read_der_tlv(data, der_start, data.len()) else {
        return Sinf2DerMetadata {
            is_pkcs7: false,
            fourcc: None,
            user_id: None,
            iv: None,
        };
    };
    if outer.0 != 0x30 {
        return Sinf2DerMetadata {
            is_pkcs7: false,
            fourcc: None,
            user_id: None,
            iv: None,
        };
    }
    let ci_children = iter_der_children(data, outer.1, outer.2);
    let empty = |is_pkcs7| Sinf2DerMetadata {
        is_pkcs7,
        fourcc: None,
        user_id: None,
        iv: None,
    };
    if ci_children.len() < 2 || ci_children[1].0 != 0xa0 {
        return empty(false);
    }
    let Some(sd_tlv) = read_der_tlv(data, ci_children[1].1, ci_children[1].2) else {
        return empty(false);
    };
    if sd_tlv.0 != 0x30 {
        return empty(false);
    }
    let mut inner_set: Option<(usize, usize)> = None;
    for (tag, vs, ve) in iter_der_children(data, sd_tlv.1, sd_tlv.2) {
        if tag != 0x30 {
            continue;
        }
        let ec_children = iter_der_children(data, vs, ve);
        if ec_children.len() >= 2
            && ec_children[0].0 == 0x06
            && data[ec_children[0].1..ec_children[0].2] == PKCS7_DATA_OID
            && ec_children[1].0 == 0xa0
        {
            let Some(oct_tlv) = read_der_tlv(data, ec_children[1].1, ec_children[1].2) else {
                continue;
            };
            if oct_tlv.0 != 0x04 {
                continue;
            }
            let Some(set_tlv) = read_der_tlv(data, oct_tlv.1, oct_tlv.2) else {
                continue;
            };
            if set_tlv.0 == 0x31 {
                inner_set = Some((set_tlv.1, set_tlv.2));
                break;
            }
        }
    }
    let Some((set_start, set_end)) = inner_set else {
        return empty(false);
    };
    for (tag, vs, ve) in iter_der_children(data, set_start, set_end) {
        if tag != 0x30 {
            continue;
        }
        let rec = iter_der_children(data, vs, ve);
        if rec.len() < 3 || rec[0].0 != 0x02 || rec[1].0 != 0x02 || rec[2].0 != 0x04 {
            continue;
        }
        let rec_type = be_uint(&data[rec[0].1..rec[0].2]);
        let rec_ver = be_uint(&data[rec[1].1..rec[1].2]);
        if rec_type != 1 || rec_ver != 1 {
            continue;
        }
        let Some(meta_tlv) = read_der_tlv(data, rec[2].1, rec[2].2) else {
            return empty(true);
        };
        if meta_tlv.0 != 0x30 {
            return empty(true);
        }
        let fields = iter_der_children(data, meta_tlv.1, meta_tlv.2);
        if fields.len() < 2 || fields[0].0 != 0x02 || fields[1].0 != 0x02 {
            return empty(true);
        }
        let fourcc = data[fields[0].1..fields[0].2].to_vec();
        let user_id = be_uint(&data[fields[1].1..fields[1].2]) as u64;
        let mut iv = None;
        for &(ftag, fvs, fve) in fields.iter().rev() {
            if ftag == 0x04 && fve - fvs == 16 {
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&data[fvs..fve]);
                iv = Some(arr);
                break;
            }
        }
        return Sinf2DerMetadata {
            is_pkcs7: true,
            fourcc: Some(fourcc),
            user_id: Some(user_id),
            iv,
        };
    }
    empty(true)
}

fn find_subslice(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= data.len() {
        return None;
    }
    data[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn rfind_subslice(data: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || data.len() < needle.len() {
        return None;
    }
    data.windows(needle.len()).rposition(|w| w == needle)
}

fn u32_be_at(data: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap())
}

pub fn find_sinf_block(data: &[u8]) -> (i64, Option<u32>) {
    let mut first_valid: i64 = -1;
    let mut start = 0usize;
    loop {
        let Some(pos) = find_subslice(data, &SINF_BLOCK_TAG, start) else {
            break;
        };
        if pos + 352 > data.len() {
            break;
        }
        if first_valid < 0 {
            first_valid = pos as i64;
        }
        if &data[pos + 8..pos + 12] != [0, 0, 0, 0] {
            start = pos + 1;
            continue;
        }
        let tt = u32_be_at(data, pos + 4);
        if matches!(tt, TT_TEXT | TT_AUDIO | TT_VIDEO) {
            return (pos as i64, Some(tt));
        }
        start = pos + 1;
    }
    (first_valid, None)
}

pub fn iv_from_sinf2(sinf2_bytes: &[u8]) -> Result<[u8; 16]> {
    let meta = parse_sinf2_der_metadata(sinf2_bytes);
    if meta.is_pkcs7 {
        return meta
            .iv
            .ok_or_else(|| Error::new("sinf2 PKCS#7 metadata does not contain a 16-byte IV"));
    }
    let (block_pos, _) = find_sinf_block(sinf2_bytes);
    let search_end = if block_pos >= 0 {
        block_pos as usize
    } else {
        sinf2_bytes.len()
    };
    let last = rfind_subslice(&sinf2_bytes[..search_end], &IV_TAG)
        .ok_or_else(|| Error::new("sinf2 does not contain a 16-byte IV marker (04 10)"))?;
    if last + 18 > sinf2_bytes.len() {
        return Err(Error::new("sinf2 IV block is shorter than 16 bytes"));
    }
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&sinf2_bytes[last + 2..last + 18]);
    Ok(iv)
}

pub fn sinf2_key_id(sinf2_bytes: &[u8]) -> Option<[u8; 4]> {
    let (pos, _) = find_sinf_block(sinf2_bytes);
    if pos < 0 || pos as usize + 352 > sinf2_bytes.len() {
        return None;
    }
    let pos = pos as usize;
    Some(sinf2_bytes[pos + 12..pos + 16].try_into().unwrap())
}

pub fn sinf2_track_type(sinf2_bytes: &[u8]) -> Option<u32> {
    find_sinf_block(sinf2_bytes).1
}

pub fn parse_video_sinf2(sinf2_bytes: &[u8]) -> Result<([u8; 16], Vec<u8>)> {
    let (pos, _) = find_sinf_block(sinf2_bytes);
    if pos >= 0 && pos as usize + 352 <= sinf2_bytes.len() {
        let pos = pos as usize;
        let sinf_iv: [u8; 16] = sinf2_bytes[pos + 16..pos + 32].try_into().unwrap();
        return Ok((sinf_iv, sinf2_bytes[pos + 32..pos + 352].to_vec()));
    }
    if sinf2_bytes.len() < 0x3b9 {
        return Err(Error::new("video sinf2 payload is too short"));
    }
    let sinf_iv: [u8; 16] = sinf2_bytes[0x399..0x3a9].try_into().unwrap();
    Ok((sinf_iv, sinf2_bytes[0x3a9..].to_vec()))
}

pub fn parse_audio_sinf2(sinf2_bytes: &[u8]) -> Result<([u8; 16], [u8; 16], [u8; 320])> {
    let iv = iv_from_sinf2(sinf2_bytes)?;
    let (pos, _) = find_sinf_block(sinf2_bytes);
    if pos < 0 || pos as usize + 352 > sinf2_bytes.len() {
        return Err(Error::new(
            "audio sinf2 does not contain a complete 04 82 01 5c block",
        ));
    }
    let pos = pos as usize;
    let sinf_iv: [u8; 16] = sinf2_bytes[pos + 16..pos + 32].try_into().unwrap();
    let mut body = [0u8; 320];
    body.copy_from_slice(&sinf2_bytes[pos + 32..pos + 352]);
    Ok((iv, sinf_iv, body))
}

// ---- Video VM ----

fn vid_derive_rks_eq_words(seed384: &[u8; 384]) -> [[u32; 4]; 11] {
    let mut d80 = [0u8; 400];
    d80[..384].copy_from_slice(seed384);

    for k in 1..24usize {
        let mut k_cur = [0u8; 16];
        if k == 1 {
            let p0 = seed384[0];
            for i in 0..16 {
                let v = if i == 0 { p0 } else { p0 ^ seed384[i] };
                k_cur[i] = v ^ VID_C1[i];
            }
            d80[MEDIA_SEED_SIZE..MEDIA_SEED_SIZE + 16].copy_from_slice(&k_cur);
        } else {
            let off = 16 * (k - 1);
            let pk0 = &VID_K0_FLAT[(k - 2) * 16..(k - 1) * 16];
            for i in 0..16 {
                k_cur[i] = seed384[off + i] ^ pk0[i];
            }
        }
        let mut rks = [[0u8; 16]; 8];
        rks[0].copy_from_slice(&VID_K0_FLAT[(k - 1) * 16..k * 16]);
        rks[1] = k_cur;
        for r in 2..8 {
            let prev = rks[r - 1];
            let mut next = [0u8; 16];
            for i in 0..16 {
                next[i] = (prev[(i + 7) & 15] ^ prev[(i + 10) & 15])
                    .wrapping_add(prev[(i + 6) & 15])
                    .wrapping_sub(prev[(i + 3) & 15]);
            }
            rks[r] = next;
        }
        let base = 16 * k;
        let mut s = [0u8; 16];
        s.copy_from_slice(&seed384[base..base + 16]);
        for rk in rks.iter().take(7) {
            let mut x = [0u8; 16];
            for i in 0..16 {
                x[i] = s[i] ^ rk[i];
            }
            s[0] = VID_SPN_SBOX[(x[0] ^ x[4] ^ x[8]) as usize];
            s[1] = VID_SPN_SBOX[(x[4] ^ x[12]) as usize];
            s[2] = VID_SPN_SBOX[(x[8] ^ x[12]) as usize];
            s[3] = VID_SPN_SBOX[x[12] as usize];
            s[4] = VID_SPN_SBOX[(x[1] ^ x[5] ^ x[9]) as usize];
            s[5] = VID_SPN_SBOX[(x[5] ^ x[13]) as usize];
            s[6] = VID_SPN_SBOX[(x[9] ^ x[13]) as usize];
            s[7] = VID_SPN_SBOX[x[13] as usize];
            s[8] = VID_SPN_SBOX[(x[2] ^ x[6] ^ x[10]) as usize];
            s[9] = VID_SPN_SBOX[(x[6] ^ x[14]) as usize];
            s[10] = VID_SPN_SBOX[(x[10] ^ x[14]) as usize];
            s[11] = VID_SPN_SBOX[x[14] as usize];
            s[12] = VID_SPN_SBOX[(x[3] ^ x[7] ^ x[11]) as usize];
            s[13] = VID_SPN_SBOX[(x[7] ^ x[15]) as usize];
            s[14] = VID_SPN_SBOX[(x[11] ^ x[15]) as usize];
            s[15] = VID_SPN_SBOX[x[15] as usize];
        }
        let rk7 = rks[7];
        for i in 0..16 {
            d80[base + i] = s[i] ^ rk7[i];
        }
    }

    let mut rk_bytes = [0u8; 176];
    for j in 0..176 {
        let i1 = u16::from_le_bytes(VID_RK_DEPS_RAW[4 * j..4 * j + 2].try_into().unwrap()) as usize;
        let i2 = u16::from_le_bytes(VID_RK_DEPS_RAW[4 * j + 2..4 * j + 4].try_into().unwrap()) as usize;
        let mut v = VID_BASE_RK[j] ^ d80[i1];
        if i2 != 0 {
            v ^= d80[i2];
        }
        rk_bytes[j] = VID_INV_M_LUT[j & 7][v as usize];
    }
    let mut out = [[0u32; 4]; 11];
    for r in 0..11 {
        for w in 0..4 {
            out[r][w] = u32_be_at(&rk_bytes, 16 * r + 4 * w);
        }
    }
    out
}

fn vid_aes_cbc_decrypt(iv16: &[u8; 16], body320: &[u8], rks: &[[u32; 4]; 11]) -> [u8; 320] {
    let mut out = [0u8; 320];
    let mut p = [u32_be_at(iv16, 0), u32_be_at(iv16, 4), u32_be_at(iv16, 8), u32_be_at(iv16, 12)];
    let rk10 = rks[10];
    let rk0 = rks[0];
    for off in (0..320).step_by(16) {
        let c0 = u32_be_at(body320, off);
        let c1 = u32_be_at(body320, off + 4);
        let c2 = u32_be_at(body320, off + 8);
        let c3 = u32_be_at(body320, off + 12);
        let mut s0 = c0 ^ rk10[0];
        let mut s1 = c1 ^ rk10[1];
        let mut s2 = c2 ^ rk10[2];
        let mut s3 = c3 ^ rk10[3];
        for r in (1..=9).rev() {
            let rk_r = rks[r];
            let t0 = VID_TD0[(s0 >> 24) as usize]
                ^ VID_TD1[((s3 >> 16) & 0xff) as usize]
                ^ VID_TD2[((s2 >> 8) & 0xff) as usize]
                ^ VID_TD3[(s1 & 0xff) as usize]
                ^ rk_r[0];
            let t1 = VID_TD0[(s1 >> 24) as usize]
                ^ VID_TD1[((s0 >> 16) & 0xff) as usize]
                ^ VID_TD2[((s3 >> 8) & 0xff) as usize]
                ^ VID_TD3[(s2 & 0xff) as usize]
                ^ rk_r[1];
            let t2 = VID_TD0[(s2 >> 24) as usize]
                ^ VID_TD1[((s1 >> 16) & 0xff) as usize]
                ^ VID_TD2[((s0 >> 8) & 0xff) as usize]
                ^ VID_TD3[(s3 & 0xff) as usize]
                ^ rk_r[2];
            let t3 = VID_TD0[(s3 >> 24) as usize]
                ^ VID_TD1[((s2 >> 16) & 0xff) as usize]
                ^ VID_TD2[((s1 >> 8) & 0xff) as usize]
                ^ VID_TD3[(s0 & 0xff) as usize]
                ^ rk_r[3];
            s0 = t0;
            s1 = t1;
            s2 = t2;
            s3 = t3;
        }
        let inv = &VID_AES_INV_SBOX;
        let w0 = u32::from_be_bytes([
            inv[(s0 >> 24) as usize],
            inv[((s3 >> 16) & 0xff) as usize],
            inv[((s2 >> 8) & 0xff) as usize],
            inv[(s1 & 0xff) as usize],
        ]) ^ rk0[0]
            ^ p[0];
        let w1 = u32::from_be_bytes([
            inv[(s1 >> 24) as usize],
            inv[((s0 >> 16) & 0xff) as usize],
            inv[((s3 >> 8) & 0xff) as usize],
            inv[(s2 & 0xff) as usize],
        ]) ^ rk0[1]
            ^ p[1];
        let w2 = u32::from_be_bytes([
            inv[(s2 >> 24) as usize],
            inv[((s1 >> 16) & 0xff) as usize],
            inv[((s0 >> 8) & 0xff) as usize],
            inv[(s3 & 0xff) as usize],
        ]) ^ rk0[2]
            ^ p[2];
        let w3 = u32::from_be_bytes([
            inv[(s3 >> 24) as usize],
            inv[((s2 >> 16) & 0xff) as usize],
            inv[((s1 >> 8) & 0xff) as usize],
            inv[(s0 & 0xff) as usize],
        ]) ^ rk0[3]
            ^ p[3];
        out[off..off + 4].copy_from_slice(&w0.to_be_bytes());
        out[off + 4..off + 8].copy_from_slice(&w1.to_be_bytes());
        out[off + 8..off + 12].copy_from_slice(&w2.to_be_bytes());
        out[off + 12..off + 16].copy_from_slice(&w3.to_be_bytes());
        p = [c0, c1, c2, c3];
    }
    out
}

fn run_video_vm(sinf_iv: &[u8], sinf_body: &[u8], seed: &[u8]) -> Result<([u8; 320], usize)> {
    let slot = slot_seed(seed)?;
    if sinf_iv.len() != 16 {
        return Err(Error::new("sinf_iv must be 16 bytes"));
    }
    if sinf_body.len() < 320 {
        return Err(Error::new("sinf_body must be at least 320 bytes"));
    }
    let iv: [u8; 16] = sinf_iv.try_into().unwrap();
    let seed384: [u8; 384] = slot[..MEDIA_SEED_SIZE].try_into().unwrap();
    let rks = vid_derive_rks_eq_words(&seed384);
    let p = vid_aes_cbc_decrypt(&iv, &sinf_body[..320], &rks);
    let mut a = u32_be_at(&p, 0) ^ 0x0B92C955;
    let mut b_st = u32_be_at(&p, 4) ^ 0x748FA032;
    let mut c_st = u32_be_at(&p, 8) ^ 0x9E27BA6E;
    let mut d_st = u32_be_at(&p, 12) ^ 0x9AAE2B07;
    let mut stream = [0u8; 304];
    for i in 0..19usize {
        let b = b_st & 0xF64049FB;
        let c = c_st & 0xFD89A22F;
        let d = d_st | 0x3E5AB83A;
        let t = b
            .wrapping_sub(c)
            .wrapping_add(d)
            .wrapping_add(0x8482AEDC)
            .wrapping_mul(0x9BAE79BF);
        let a_plus = a.wrapping_add(0x9B652BA8);
        let x = (a_plus ^ t ^ 0x44B77984) & 0xFFFF_FFFF;
        let a1 = x.wrapping_add(a_plus);
        let c1 = c.wrapping_sub(x);
        let d1 = d ^ x;
        let o = (((x ^ c1) ^ 0x5E1ABEB5).wrapping_sub(d1).wrapping_sub(a1)).wrapping_add(0x08A40BF3);
        a = o;
        b_st = o ^ c1;
        c_st = d1.wrapping_sub(o);
        d_st = a1.wrapping_sub(o);
        let off = 16 * i;
        stream[off..off + 4].copy_from_slice(&a.to_be_bytes());
        stream[off + 4..off + 8].copy_from_slice(&b_st.to_be_bytes());
        stream[off + 8..off + 12].copy_from_slice(&c_st.to_be_bytes());
        stream[off + 12..off + 16].copy_from_slice(&d_st.to_be_bytes());
    }
    let mut state = [0u8; 320];
    for i in 0..16 {
        state[i] = p[i] ^ 0x28;
    }
    for j in 0..304 {
        state[16 + j] = p[VID_PERM[j] as usize] ^ stream[j] ^ 0x28;
    }
    Ok((state, 0))
}

fn d98_pair_indices(r: usize, j: usize) -> (usize, usize) {
    let w0 = 4 + (10 - r) * 4 + j;
    let w1 = if r >= 7 {
        48 + (10 - r) * 4 + j
    } else if r <= 1 {
        64 + (1 - r) * 4 + j
    } else {
        76 + j
    };
    (w0, w1)
}

fn d98_to_x44(d98_bytes: &[u8]) -> [[u32; 4]; 11] {
    let mut dw = [0u32; 80];
    for i in 0..80 {
        dw[i] = u32::from_le_bytes(d98_bytes[4 * i..4 * i + 4].try_into().unwrap());
    }
    let mut x44 = [[0u32; 4]; 11];
    for r in 0..11 {
        for j in 0..4 {
            let (i0, i1) = d98_pair_indices(r, j);
            x44[r][j] = bswap32(dw[i0] ^ dw[i1]) ^ VID_G_MASK[r][j];
        }
    }
    x44
}

fn d98_to_k0(d98_bytes: &[u8]) -> Result<[u8; 16]> {
    let x44 = d98_to_x44(d98_bytes);
    let mut cols = [[0u64; 3]; 64];
    let mut col_idx = 0usize;
    for col in 0..8usize {
        for row in 0..8usize {
            let mut e_basis = [0u8; 8];
            e_basis[col] = 1u8 << row;
            let dk0: [u32; 4] = std::array::from_fn(|j| {
                apply_diag8(&VID_M_INV, apply_uniform8(&e_basis, x44[0][j]))
            });
            let dk1: [u32; 4] = std::array::from_fn(|j| {
                apply_diag8(&VID_M_INV, apply_uniform8(&e_basis, x44[1][j]))
            });
            let dk9: [u32; 4] = std::array::from_fn(|j| {
                apply_diag8(&VID_M_INV, apply_uniform8(&e_basis, x44[9][j]))
            });
            let dk10: [u32; 4] = std::array::from_fn(|j| {
                apply_diag8(&VID_M_INV, apply_uniform8(&e_basis, x44[10][j]))
            });
            let k1 = dk1.map(mc_word);
            let k9 = dk9.map(mc_word);
            let mut eqs = [0u32; 8];
            let mut n = 0;
            for j in 1..4 {
                eqs[n] = k1[j] ^ dk0[j] ^ k1[j - 1];
                n += 1;
            }
            for j in 1..4 {
                eqs[n] = dk10[j] ^ k9[j] ^ dk10[j - 1];
                n += 1;
            }
            let _ = n;
            let mut word_bits = [0u64; 3];
            for (idx, w) in eqs.iter().take(6).enumerate() {
                for b in 0..32 {
                    if (w >> b) & 1 != 0 {
                        let bit = 32 * idx + b;
                        word_bits[bit / 64] |= 1u64 << (bit % 64);
                    }
                }
            }
            cols[col_idx] = word_bits;
            col_idx += 1;
        }
    }
    let mut rows = [0u64; 192];
    for r in 0..192 {
        let mut bits = 0u64;
        for (c, col_bits) in cols.iter().enumerate() {
            if (col_bits[r / 64] >> (r % 64)) & 1 != 0 {
                bits |= 1u64 << c;
            }
        }
        rows[r] = bits;
    }
    let mut piv = 0usize;
    let mut piv_cols: Vec<usize> = Vec::new();
    for c in 0..64 {
        let found = (piv..192).find(|&r| (rows[r] >> c) & 1 != 0);
        let Some(found) = found else {
            continue;
        };
        rows.swap(piv, found);
        for r in 0..192 {
            if r != piv && (rows[r] >> c) & 1 != 0 {
                rows[r] ^= rows[piv];
            }
        }
        piv_cols.push(c);
        piv += 1;
    }
    let free_cols: Vec<usize> = (0..64).filter(|c| !piv_cols.contains(c)).collect();
    let mut basis_bits: Vec<u64> = Vec::new();
    for fc in free_cols {
        let mut vec_bits = 1u64 << fc;
        for (idx, pc) in piv_cols.iter().enumerate() {
            if (rows[idx] >> fc) & 1 != 0 {
                vec_bits |= 1u64 << pc;
            }
        }
        basis_bits.push(vec_bits);
    }
    if basis_bits.is_empty() {
        return Err(Error::new(
            "video sinf2 was not wrapped for this account's FairPlay keybag \
             (no AES-128 key-schedule solution; seed/keybag mismatch)",
        ));
    }
    if basis_bits.len() > 12 {
        return Err(Error::new("unexpected GF(2) nullspace dimension for video sinf2"));
    }
    let mut matches: Vec<[u8; 16]> = Vec::new();
    for mask in 1u32..(1u32 << basis_bits.len()) {
        let mut e_bits = 0u64;
        for (bi, bvec) in basis_bits.iter().enumerate() {
            if (mask >> bi) & 1 != 0 {
                e_bits ^= *bvec;
            }
        }
        let e_cand: [u8; 8] = std::array::from_fn(|c| ((e_bits >> (c * 8)) & 0xff) as u8);
        let mut dk = [[0u32; 4]; 11];
        for r in 0..11 {
            for j in 0..4 {
                dk[r][j] = apply_diag8(&VID_M_INV, apply_uniform8(&e_cand, x44[r][j]));
            }
        }
        let k0: [u8; 16] = std::array::from_fn(|i| dk[0][i / 4].to_be_bytes()[i % 4]);
        if dk == aes128_eq_dec_schedule(&k0) {
            matches.push(k0);
        }
    }
    if matches.len() != 1 {
        return Err(Error::new("video sinf2 failed AES-128 key-schedule verification"));
    }
    Ok(matches[0])
}

pub fn derive_video_key_iv(sinf2_bytes: &[u8], seed: &[u8]) -> Result<([u8; 16], [u8; 16], usize)> {
    if let Some(tt) = sinf2_track_type(sinf2_bytes) {
        if tt != TT_VIDEO {
            return Err(Error::new("sinf2 track type is not video"));
        }
    }
    let iv = iv_from_sinf2(sinf2_bytes)?;
    let (sinf_iv, sinf_body) = parse_video_sinf2(sinf2_bytes)?;
    let (d98, steps) = run_video_vm(&sinf_iv, &sinf_body, seed)?;
    let key = d98_to_k0(&d98)?;
    Ok((key, iv, steps))
}

// ---- Audio/Subtitle RK88 decoder ----

fn find_rk88_pairs(groups: &[[u32; 4]; 22]) -> Result<Vec<(usize, usize, u32)>> {
    let mut compat: Vec<Vec<(usize, u32)>> = vec![Vec::new(); 22];
    for i in 0..22 {
        let gi = groups[i];
        for j in i + 1..22 {
            let gj = groups[j];
            let x0 = gi[0] ^ gj[0];
            if gi[1] ^ gj[1] == x0 && gi[2] ^ gj[2] == x0 && gi[3] ^ gj[3] == x0 {
                compat[i].push((j, x0));
                compat[j].push((i, x0));
            }
        }
    }
    let mut pairs = Vec::new();
    let mut used = [false; 22];
    for i in 0..22 {
        if used[i] {
            continue;
        }
        for &(j, xor_val) in &compat[i] {
            if j > i && !used[j] {
                pairs.push((i, j, xor_val));
                used[i] = true;
                used[j] = true;
                break;
            }
        }
    }
    if pairs.len() == 11 {
        return Ok(pairs);
    }

    fn backtrack(
        idx: usize,
        compat: &[Vec<(usize, u32)>],
        taken: &mut [bool; 22],
        matched: &mut Vec<(usize, usize, u32)>,
    ) -> bool {
        let mut idx = idx;
        while idx < 22 && taken[idx] {
            idx += 1;
        }
        if idx == 22 {
            return matched.len() == 11;
        }
        taken[idx] = true;
        for &(j, xor_val) in &compat[idx] {
            if j > idx && !taken[j] {
                taken[j] = true;
                matched.push((idx, j, xor_val));
                if backtrack(idx + 1, compat, taken, matched) {
                    return true;
                }
                matched.pop();
                taken[j] = false;
            }
        }
        taken[idx] = false;
        false
    }

    let mut matched = Vec::new();
    let mut taken = [false; 22];
    if backtrack(0, &compat, &mut taken, &mut matched) {
        return Ok(matched);
    }
    Err(Error::new("audio RK88 pairing failed"))
}

fn find_rk88_chains(
    groups: &[[u32; 4]; 22],
    reps: &[usize],
) -> Result<Vec<Vec<usize>>> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); 22];
    let mut indeg = [0i32; 22];
    let mut total_edges = 0usize;
    for &a in reps {
        let ga = groups[a];
        for &b in reps {
            if a == b {
                continue;
            }
            let gb = groups[b];
            let d1 = gb[1] ^ gb[0] ^ ga[1];
            if gb[2] ^ gb[1] ^ ga[2] == d1 && gb[3] ^ gb[2] ^ ga[3] == d1 {
                adj[a].push(b);
                indeg[b] += 1;
                total_edges += 1;
            }
        }
    }
    if total_edges == 0 {
        return Err(Error::new(
            "audio sinf2 was not wrapped for this account's FairPlay keybag \
             (RK88 chain has no valid edges; seed/keybag mismatch)",
        ));
    }
    let starts: Vec<usize> = reps
        .iter()
        .copied()
        .filter(|&r| !adj[r].is_empty() && indeg[r] == 0)
        .collect();
    if starts.len() == 1
        && reps
            .iter()
            .all(|&r| adj[r].is_empty() || adj[r].len() == 1)
    {
        let mut chain = vec![starts[0]];
        let mut seen = vec![starts[0]];
        while let Some(&last) = chain.last() {
            if adj[last].is_empty() {
                break;
            }
            let next = adj[last][0];
            if seen.contains(&next) {
                break;
            }
            seen.push(next);
            chain.push(next);
        }
        if chain.len() == 9 {
            return Ok(vec![chain]);
        }
    }
    let mut ordered_roots = starts.clone();
    for &r in reps {
        if !adj[r].is_empty() && !ordered_roots.contains(&r) {
            ordered_roots.push(r);
        }
    }
    let mut chains = Vec::new();
    fn dfs(
        node: usize,
        adj: &[Vec<usize>],
        path: &mut Vec<usize>,
        visited: &mut [bool; 22],
        chains: &mut Vec<Vec<usize>>,
    ) {
        if path.len() == 9 {
            chains.push(path.clone());
            return;
        }
        for &nb in &adj[node] {
            if !visited[nb] {
                visited[nb] = true;
                path.push(nb);
                dfs(nb, adj, path, visited, chains);
                path.pop();
                visited[nb] = false;
            }
        }
    }
    for root in ordered_roots {
        let mut path = vec![root];
        let mut visited = [false; 22];
        visited[root] = true;
        dfs(root, &adj, &mut path, &mut visited, &mut chains);
    }
    if chains.is_empty() {
        return Err(Error::new("audio RK88 chain start ambiguous"));
    }
    Ok(chains)
}

fn decode_rk88(rk88: &[u32; 88], m_inv: &[[u8; 8]; 4]) -> Result<[u8; 16]> {
    let mut groups = [[0u32; 4]; 22];
    for g in 0..22 {
        groups[g].copy_from_slice(&rk88[4 * g..4 * g + 4]);
    }
    let pairs = find_rk88_pairs(&groups)?;
    let reps: Vec<usize> = pairs.iter().map(|p| p.0).collect();
    let chains = find_rk88_chains(&groups, &reps)?;
    for chain in chains {
        let rem: Vec<usize> = reps.iter().copied().filter(|r| !chain.contains(r)).collect();
        if rem.len() != 2 {
            continue;
        }
        let g1 = groups[chain[0]];
        let dk0_1 = mc_word(apply_diag8(m_inv, g1[1] ^ g1[0]));
        let dk0_2 = mc_word(apply_diag8(m_inv, g1[2] ^ g1[1]));
        let dk0_3 = mc_word(apply_diag8(m_inv, g1[3] ^ g1[2]));
        for &(r0_id, r10_id) in &[(rem[0], rem[1]), (rem[1], rem[0])] {
            let g0 = groups[r0_id];
            let c0_1 = apply_diag8(m_inv, g0[1]) ^ dk0_1;
            let c0_2 = apply_diag8(m_inv, g0[2]) ^ dk0_2;
            let c0_3 = apply_diag8(m_inv, g0[3]) ^ dk0_3;
            if !(c0_1 == c0_2 && c0_1 == c0_3) {
                continue;
            }
            let dk0_0 = apply_diag8(m_inv, g0[0]) ^ c0_1;
            let k0: [u8; 16] = std::array::from_fn(|i| {
                [dk0_0, dk0_1, dk0_2, dk0_3][i / 4].to_be_bytes()[i % 4]
            });
            let sched = aes128_eq_dec_schedule(&k0);
            let mut order = vec![r0_id];
            order.extend(chain.iter().copied());
            order.push(r10_id);
            let mut ok_rounds = 0usize;
            for (r_idx, &gid) in order.iter().enumerate() {
                let g = groups[gid];
                let m: [u32; 4] =
                    std::array::from_fn(|j| apply_diag8(m_inv, g[j]) ^ sched[r_idx][j]);
                if m[0] == m[1] && m[0] == m[2] && m[0] == m[3] {
                    ok_rounds += 1;
                }
            }
            if ok_rounds == 11 {
                return Ok(k0);
            }
        }
    }
    Err(Error::new("audio RK88 failed AES-128 key-schedule verification"))
}

fn decode_audio_rk88(rk88: &[u32; 88]) -> Result<[u8; 16]> {
    decode_rk88(rk88, &AUD_M_INV)
}

fn decode_text_rk88(rk88: &[u32; 88]) -> Result<[u8; 16]> {
    decode_rk88(rk88, &TEXT_M_INV)
}

// ---- Text/Subtitle VM ----

fn text_derive_eq_rks(seed384: &[u8; 384]) -> [[u32; 4]; 11] {
    let mut buf = [0u8; 384];
    let p0 = seed384[0];
    buf[0] = p0;
    let mut h = [0u8; 16];
    h[0] = p0 ^ VID_C1[0];
    for i in 1..16 {
        let v = p0 ^ seed384[i];
        buf[i] = v;
        h[i] = v ^ VID_C1[i];
    }
    let q = &VID_SPN_SBOX;
    for k in 1..24usize {
        let cur = &seed384[16 * k..16 * (k + 1)];
        let rk = &VID_K0_FLAT[(k - 1) * 16..k * 16];
        let mut x = [0u8; 16];
        for i in 0..16 {
            x[i] = cur[i] ^ rk[i];
        }
        let mut s = [0u8; 16];
        for c in 0..4 {
            let a = x[c];
            let b = x[4 + c];
            let cc = x[8 + c];
            let d = x[12 + c];
            s[c] = q[(a ^ b ^ cc) as usize];
            s[4 + c] = q[(b ^ d) as usize];
            s[8 + c] = q[(cc ^ d) as usize];
            s[12 + c] = q[d as usize];
        }
        let mut hk = h;
        for _ in 0..6 {
            let mut t = [0u8; 16];
            for r in 0..4 {
                for c in 0..4 {
                    t[4 * r + c] = s[4 * c + r] ^ hk[4 * r + c];
                }
            }
            for c in 0..4 {
                let a = t[c];
                let b = t[4 + c];
                let cc = t[8 + c];
                let d = t[12 + c];
                s[c] = q[(a ^ b ^ cc) as usize];
                s[4 + c] = q[(b ^ d) as usize];
                s[8 + c] = q[(cc ^ d) as usize];
                s[12 + c] = q[d as usize];
            }
            let old = hk;
            for i in 0..16 {
                hk[i] = (old[(i + 10) & 15] ^ old[(i + 7) & 15])
                    .wrapping_add(old[(i + 6) & 15])
                    .wrapping_sub(old[(i + 3) & 15]);
            }
        }
        let off = 16 * k;
        for r in 0..4 {
            for c in 0..4 {
                buf[off + 4 * r + c] = s[4 * c + r] ^ hk[4 * r + c];
            }
        }
        h = x;
    }
    let luts = &TEXT_M_INV_LUTS;
    let mut rks = Vec::with_capacity(11);
    let mut idx = 0usize;
    for _ in 0..11 {
        let mut words = [0u32; 4];
        for col in 0..4 {
            let base_lut = if col & 1 == 0 { 0 } else { 4 };
            let mut w = 0u32;
            for row in 0..4 {
                let [a_i, b_i, c_i] = TEXT_EQ_MAP[idx];
                idx += 1;
                let v = luts[base_lut + row][(buf[a_i as usize] ^ buf[b_i as usize] ^ c_i as u8) as usize];
                w = (w << 8) | (v as u32);
            }
            words[col] = w;
        }
        rks.push(words);
    }
    let mut out = [[0u32; 4]; 11];
    for (i, row) in rks.iter().rev().enumerate() {
        out[i] = *row;
    }
    out
}

fn run_text_vm(sinf_iv: &[u8], sinf_body: &[u8], seed: &[u8]) -> Result<([u32; 88], usize)> {
    let slot = slot_seed(seed)?;
    if sinf_iv.len() != 16 {
        return Err(Error::new("sinf_iv must be 16 bytes"));
    }
    if sinf_body.len() < 320 {
        return Err(Error::new("sinf_body must be at least 320 bytes"));
    }
    let iv: [u8; 16] = sinf_iv.try_into().unwrap();
    let seed384: [u8; 384] = slot[..MEDIA_SEED_SIZE].try_into().unwrap();
    let eq_rks = text_derive_eq_rks(&seed384);
    let h2_pre = vid_aes_cbc_decrypt(&iv, &sinf_body[..320], &eq_rks);
    let mut h2 = [0u8; 320];
    for i in 0..320 {
        h2[i] = h2_pre[TEXT_PERM[i] as usize];
    }
    let mut hdr = [0u8; 16];
    for i in 0..16 {
        hdr[i] = h2[i] ^ TEXT_K4[i];
    }
    let mut w0 = u32_be_at(&hdr, 0);
    let mut w1 = u32_be_at(&hdr, 4);
    let mut w2 = u32_be_at(&hdr, 8);
    let mut w3 = u32_be_at(&hdr, 12);
    for blk in 1..20usize {
        let a0 = w0 & 0x84465EFF;
        let a1 = w1 & 0x3F9909B2;
        let a2 = w2 ^ 0x402EE900;
        let a3 = w3 | 0xD0623C75;
        let t1 = (a3.wrapping_add(a1) ^ 0xB851DB16).wrapping_add(0xB0E02C5C);
        let t2 = a2.wrapping_add(t1);
        let t3 = (a0 ^ t2).wrapping_add(0x33BFC7AF);
        let d1 = a1.wrapping_sub(t3);
        let d2 = a2.wrapping_sub(t3);
        let u = d2.wrapping_add(d1 ^ t3).wrapping_sub(0x54B5BC05);
        let v = a0 ^ t3;
        w0 = v ^ u ^ 0x8EB846BE;
        w1 = w0.wrapping_add(d1);
        w2 = w0.wrapping_add(d2);
        w3 = v ^ w0;
        let off = 16 * blk;
        let x0 = u32_be_at(&h2, off);
        let x1 = u32_be_at(&h2, off + 4);
        let x2 = u32_be_at(&h2, off + 8);
        let x3 = u32_be_at(&h2, off + 12);
        h2[off..off + 4].copy_from_slice(&(x0 ^ w0).to_be_bytes());
        h2[off + 4..off + 8].copy_from_slice(&(x1 ^ w1).to_be_bytes());
        h2[off + 8..off + 12].copy_from_slice(&(x2 ^ w2).to_be_bytes());
        h2[off + 12..off + 16].copy_from_slice(&(x3 ^ w3).to_be_bytes());
    }
    let mut mat_a = [0u8; 8];
    let mut mat_b = [0u8; 8];
    for i in 0..8 {
        mat_a[i] = h2[288 + i] ^ h2[304 + i] ^ TEXT_CA[i];
        mat_b[i] = h2[296 + i] ^ h2[312 + i] ^ TEXT_CB[i];
    }
    let mat_c: [u8; 8] = std::array::from_fn(|i| mat8_apply(&mat_a, mat_b[i]));
    let h1: [u8; 256] = std::array::from_fn(|x| mat8_apply(&mat_c, x as u8));
    let mut rk = [0u32; 88];
    for row in TEXT_S5_ROUNDS {
        let base = row[0] as usize;
        let partner = row[1] as usize;
        let ga = row[2] as usize;
        let gb = row[3] as usize;
        let ca = row[4];
        let diff = row[5];
        let cb = ca ^ diff;
        let kin = &row[6..22];
        for j in 0..4 {
            let off = 4 * j;
            let w = ((h1[(h2[base + off] ^ h2[partner + off] ^ kin[off] as u8) as usize] as u32) << 24)
                | ((h1[(h2[base + off + 1] ^ h2[partner + off + 1] ^ kin[off + 1] as u8) as usize]
                    as u32)
                    << 16)
                | ((h1[(h2[base + off + 2] ^ h2[partner + off + 2] ^ kin[off + 2] as u8) as usize]
                    as u32)
                    << 8)
                | (h1[(h2[base + off + 3] ^ h2[partner + off + 3] ^ kin[off + 3] as u8) as usize]
                    as u32);
            rk[ga * 4 + j] = w ^ ca;
            rk[gb * 4 + j] = w ^ cb;
        }
    }
    Ok((rk, 0))
}

pub fn derive_text_key_iv(sinf2_bytes: &[u8], seed: &[u8]) -> Result<([u8; 16], [u8; 16], usize)> {
    if let Some(tt) = sinf2_track_type(sinf2_bytes) {
        if tt != TT_TEXT {
            return Err(Error::new("sinf2 track type is not text/subtitle"));
        }
    }
    let (iv, sinf_iv, sinf_body) = parse_audio_sinf2(sinf2_bytes)?;
    let (rk, steps) = run_text_vm(&sinf_iv, &sinf_body, seed)?;
    let key = decode_text_rk88(&rk)?;
    Ok((key, iv, steps))
}

// ---- Audio VM ----

fn aud_decrypt_seed384(seed384: &[u8; 384]) -> [u8; 384] {
    let sbox = &VID_SPN_SBOX;
    let mask = &AUD_SEED_MASK384;
    let b0 = seed384[0] ^ mask[0];
    let mut s = [0u8; 16];
    s[0] = b0;
    for j in 1..16 {
        s[j] = seed384[j] ^ b0 ^ mask[j];
    }
    let mut out = [0u8; 384];
    out[..16].copy_from_slice(&s);
    for blk in 0..23usize {
        let off = 16 + (blk << 4);
        let mut cw = [0u8; 16];
        for j in 0..16 {
            cw[j] = seed384[off + j] ^ mask[off + j];
        }
        let mut a = cw;
        let mut k = s;
        for _ in 0..7 {
            let n0 = sbox[(a[0] ^ a[4] ^ a[8]) as usize] ^ k[0];
            let n1 = sbox[(a[4] ^ a[12]) as usize] ^ k[1];
            let n2 = sbox[(a[8] ^ a[12]) as usize] ^ k[2];
            let n3 = sbox[a[12] as usize] ^ k[3];
            let n4 = sbox[(a[1] ^ a[5] ^ a[9]) as usize] ^ k[4];
            let n5 = sbox[(a[5] ^ a[13]) as usize] ^ k[5];
            let n6 = sbox[(a[9] ^ a[13]) as usize] ^ k[6];
            let n7 = sbox[a[13] as usize] ^ k[7];
            let n8 = sbox[(a[2] ^ a[6] ^ a[10]) as usize] ^ k[8];
            let n9 = sbox[(a[6] ^ a[14]) as usize] ^ k[9];
            let n10 = sbox[(a[10] ^ a[14]) as usize] ^ k[10];
            let n11 = sbox[a[14] as usize] ^ k[11];
            let n12 = sbox[(a[3] ^ a[7] ^ a[11]) as usize] ^ k[12];
            let n13 = sbox[(a[7] ^ a[15]) as usize] ^ k[13];
            let n14 = sbox[(a[11] ^ a[15]) as usize] ^ k[14];
            let n15 = sbox[a[15] as usize] ^ k[15];
            a = [n0, n1, n2, n3, n4, n5, n6, n7, n8, n9, n10, n11, n12, n13, n14, n15];
            let nk = [
                (k[7] ^ k[10]).wrapping_add(k[6]).wrapping_sub(k[3]),
                (k[8] ^ k[11]).wrapping_add(k[7]).wrapping_sub(k[4]),
                (k[9] ^ k[12]).wrapping_add(k[8]).wrapping_sub(k[5]),
                (k[10] ^ k[13]).wrapping_add(k[9]).wrapping_sub(k[6]),
                (k[11] ^ k[14]).wrapping_add(k[10]).wrapping_sub(k[7]),
                (k[12] ^ k[15]).wrapping_add(k[11]).wrapping_sub(k[8]),
                (k[13] ^ k[0]).wrapping_add(k[12]).wrapping_sub(k[9]),
                (k[14] ^ k[1]).wrapping_add(k[13]).wrapping_sub(k[10]),
                (k[15] ^ k[2]).wrapping_add(k[14]).wrapping_sub(k[11]),
                (k[0] ^ k[3]).wrapping_add(k[15]).wrapping_sub(k[12]),
                (k[1] ^ k[4]).wrapping_add(k[0]).wrapping_sub(k[13]),
                (k[2] ^ k[5]).wrapping_add(k[1]).wrapping_sub(k[14]),
                (k[3] ^ k[6]).wrapping_add(k[2]).wrapping_sub(k[15]),
                (k[4] ^ k[7]).wrapping_add(k[3]).wrapping_sub(k[0]),
                (k[5] ^ k[8]).wrapping_add(k[4]).wrapping_sub(k[1]),
                (k[6] ^ k[9]).wrapping_add(k[5]).wrapping_sub(k[2]),
            ];
            k = nk;
        }
        out[off..off + 16].copy_from_slice(&a);
        s = cw;
    }
    out
}

fn aud_derive_eq_rks(seed384: &[u8; 384]) -> [[u32; 4]; 11] {
    let d80 = aud_decrypt_seed384(seed384);
    let mut b = [0u8; 176];
    for (i, row) in AUD_DRK_UNPACKED.iter().enumerate() {
        let k0 = row[0] as usize;
        let k1 = row[1] as usize;
        let tbl = row[2] as usize;
        let c0 = row[3] as u8;
        b[i] = c0 ^ TEXT_M_INV_LUTS[tbl][(d80[k0] ^ d80[k1]) as usize];
    }
    let mut rks = [[0u32; 4]; 11];
    for r in 0..11 {
        let base = r << 4;
        for w in 0..4 {
            rks[r][w] = u32_be_at(&b, base + 4 * w);
        }
    }
    let mut out = [[0u32; 4]; 11];
    for (i, row) in rks.iter().rev().enumerate() {
        out[i] = *row;
    }
    out
}

fn aud_prng_stream_304(hdr16: &[u8]) -> [u8; 304] {
    let mut x0 = u32_be_at(hdr16, 0) ^ 0xC7F83DFE;
    let mut x1 = u32_be_at(hdr16, 4) ^ 0x1A090DCC;
    let mut x2 = u32_be_at(hdr16, 8) ^ 0x6C96DFA0;
    let mut x3 = u32_be_at(hdr16, 12) ^ 0x5703BA80;
    let mut out = [0u8; 304];
    for i in 0..19usize {
        let a = x0 ^ 0x1728345F;
        let b = x1 ^ 0x86692168;
        let c = x2 & 0x6ED410DD;
        let d = x3.wrapping_sub(0xA4948C46);
        let t = (d.wrapping_sub(b) ^ c ^ 0x8784A958)
            .wrapping_sub(0xF3A082CB)
            .wrapping_add(a)
            .wrapping_mul(0xD50C5A3D);
        let p = b.wrapping_sub(t);
        let q = c.wrapping_add(t);
        let r = b.wrapping_add(0x5FF19409).wrapping_sub(q);
        let u = t ^ a;
        x0 = (r ^ u).wrapping_mul(0x19BC0307);
        x1 = p.wrapping_sub(x0);
        x2 = q.wrapping_sub(x0);
        x3 = u ^ x0;
        let off = i << 4;
        out[off..off + 4].copy_from_slice(&x0.to_be_bytes());
        out[off + 4..off + 8].copy_from_slice(&x1.to_be_bytes());
        out[off + 8..off + 12].copy_from_slice(&x2.to_be_bytes());
        out[off + 12..off + 16].copy_from_slice(&x3.to_be_bytes());
    }
    out
}

fn run_audio_vm(sinf_iv: &[u8], sinf_body: &[u8], seed: &[u8]) -> Result<([u32; 88], usize)> {
    let slot = slot_seed(seed)?;
    if sinf_iv.len() != 16 {
        return Err(Error::new("sinf_iv must be 16 bytes"));
    }
    if sinf_body.len() < 320 {
        return Err(Error::new("sinf_body must be at least 320 bytes"));
    }
    let iv: [u8; 16] = sinf_iv.try_into().unwrap();
    let seed384: [u8; 384] = slot[..MEDIA_SEED_SIZE].try_into().unwrap();
    let eq_rks = aud_derive_eq_rks(&seed384);
    let raw = vid_aes_cbc_decrypt(&iv, &sinf_body[..320], &eq_rks);
    let stm = aud_prng_stream_304(&raw[..16]);
    let mut s = [0u8; 320];
    s[..16].copy_from_slice(&raw[..16]);
    for i in 0..304 {
        s[16 + i] = raw[AUD_PERM304[i] as usize] ^ stm[i];
    }
    let mut a_cols = [0u8; 8];
    let mut b_cols = [0u8; 8];
    for j in 0..8 {
        a_cols[j] = s[288 + j] ^ s[304 + j] ^ AUD_CA[j];
        b_cols[j] = s[296 + j] ^ s[312 + j] ^ AUD_CB[j];
    }
    let e_cols: [u8; 8] = std::array::from_fn(|j| mat8_apply(&a_cols, b_cols[j]));
    let mut e_tbl = [0u8; 256];
    for bit in 0..8usize {
        let col = e_cols[bit];
        let step = 1usize << bit;
        let mut base = 0usize;
        while base < 256 {
            for k in base..base + step {
                e_tbl[k + step] = e_tbl[k] ^ col;
            }
            base += step << 1;
        }
    }
    let mut out = [0u32; 88];
    for row in AUD_GROUPS11 {
        let ga = row[0] as usize;
        let gb = row[1] as usize;
        let b1 = row[2] as usize;
        let b2 = row[3] as usize;
        let ma = row[4];
        let mb = row[5];
        let cs = &row[6..22];
        let o1 = b1 << 4;
        let o2 = b2 << 4;
        let ga4 = ga << 2;
        let gb4 = gb << 2;
        for w in 0..4usize {
            let j = w << 2;
            let word = ((e_tbl[(s[o1 + j] ^ s[o2 + j] ^ cs[j] as u8) as usize] as u32) << 24)
                | ((e_tbl[(s[o1 + j + 1] ^ s[o2 + j + 1] ^ cs[j + 1] as u8) as usize] as u32)
                    << 16)
                | ((e_tbl[(s[o1 + j + 2] ^ s[o2 + j + 2] ^ cs[j + 2] as u8) as usize] as u32)
                    << 8)
                | (e_tbl[(s[o1 + j + 3] ^ s[o2 + j + 3] ^ cs[j + 3] as u8) as usize] as u32);
            out[ga4 + w] = word ^ ma;
            out[gb4 + w] = word ^ mb;
        }
    }
    Ok((out, 0))
}

pub fn derive_audio_key_iv(sinf2_bytes: &[u8], seed: &[u8]) -> Result<([u8; 16], [u8; 16], usize)> {
    if sinf2_track_type(sinf2_bytes) == Some(TT_TEXT) {
        return derive_text_key_iv(sinf2_bytes, seed);
    }
    if let Some(tt) = sinf2_track_type(sinf2_bytes) {
        if tt != TT_AUDIO {
            return Err(Error::new("sinf2 track type is not audio"));
        }
    }
    let (iv, sinf_iv, sinf_body) = parse_audio_sinf2(sinf2_bytes)?;
    let (rk, steps) = run_audio_vm(&sinf_iv, &sinf_body, seed)?;
    let key = decode_audio_rk88(&rk)?;
    Ok((key, iv, steps))
}

pub fn derive_track_key_iv(
    sinf2_bytes: &[u8],
    track: &str,
    seed: &[u8],
) -> Result<([u8; 16], [u8; 16], usize)> {
    let normalized = track.trim().to_lowercase();
    if !["video", "audio", "subtitle", "text", "clcp"].contains(&normalized.as_str()) {
        return Err(Error::new("track must be 'audio', 'video', or 'subtitle'"));
    }
    let tt = sinf2_track_type(sinf2_bytes);
    let expected = match tt {
        Some(TT_VIDEO) => Some("video"),
        Some(TT_AUDIO) => Some("audio"),
        Some(TT_TEXT) => Some("subtitle"),
        _ => None,
    };
    let requested = match normalized.as_str() {
        "text" | "clcp" => "subtitle",
        other => other,
    };
    if let Some(expected) = expected {
        if requested != expected && !(expected == "subtitle" && normalized == "audio") {
            return Err(Error::new(
                "sinf2 track type does not match requested track",
            ));
        }
    }
    if tt == Some(TT_TEXT) {
        return derive_text_key_iv(sinf2_bytes, seed);
    }
    if tt == Some(TT_AUDIO) {
        return derive_audio_key_iv(sinf2_bytes, seed);
    }
    if normalized == "video" {
        return derive_video_key_iv(sinf2_bytes, seed);
    }
    if matches!(normalized.as_str(), "subtitle" | "text" | "clcp") {
        return derive_text_key_iv(sinf2_bytes, seed);
    }
    derive_audio_key_iv(sinf2_bytes, seed)
}

pub fn resolve_sinf_tracks(
    entries: &[(i32, Vec<u8>)],
    is_video: bool,
) -> Vec<(i32, String, Vec<u8>)> {
    let mut ordered: Vec<(i32, Vec<u8>)> = entries.to_vec();
    ordered.sort_by_key(|(tid, _)| *tid);
    if !is_video && ordered.len() == 1 {
        let (tid, raw) = ordered.into_iter().next().unwrap();
        return vec![(tid, "audio".to_owned(), raw)];
    }
    let tts: Vec<Option<u32>> = ordered
        .iter()
        .map(|(_, raw)| sinf2_track_type(raw))
        .collect();
    if ordered.len() > 1 && tts.iter().all(|tt| tt.is_some()) {
        let values: Vec<u32> = tts.iter().map(|tt| tt.unwrap()).collect();
        let mut sorted = values.clone();
        sorted.sort_unstable();
        sorted.dedup();
        if sorted.len() == values.len() {
            return ordered
                .into_iter()
                .zip(tts)
                .map(|((tid, raw), tt)| {
                    let track = match tt.unwrap() {
                        TT_VIDEO => "video",
                        TT_AUDIO => "audio",
                        _ => "subtitle",
                    };
                    (tid, track.to_owned(), raw)
                })
                .collect();
        }
    }
    let mut out = Vec::new();
    for (tid, raw) in ordered {
        let track = if tid == 1 && is_video {
            "video"
        } else if tid == 2 || (tid == 1 && !is_video) {
            "audio"
        } else if tid == 3 {
            "subtitle"
        } else {
            continue;
        };
        out.push((tid, track.to_owned(), raw));
    }
    out
}

/// hiro `_resolve_media_seed`'s "no seed configured" message (kept verbatim so
/// CLI/GUI users see the same guidance as the reference implementation).
pub const SEED_NOT_CONFIGURED: &str = "Classic media seed is not configured for this account (provide IC-Info.sids + device.json, <state>/media_d80.bin, or --d80)";

/// Derive AES-128 keys/IVs for every track declared in a Classic asset sinfs
/// list using one explicit seed for all sinf2 entries (hiro
/// `derive_asset_keys` without a seed context).
pub fn derive_asset_keys(
    entries: &[(i32, Vec<u8>)],
    is_video: bool,
    include_subtitles: bool,
    seed: &[u8],
) -> Result<BTreeMap<String, TrackKeyMaterial>> {
    derive_asset_keys_resolved(entries, is_video, include_subtitles, &|_| Ok(Some(seed.to_vec())))
}

/// Like [`derive_asset_keys`], but resolves the 384-byte seed per sinf2 entry
/// (hiro `derive_asset_keys(..., seed_context=...)`). Account-field seed
/// derivation depends on per-sinf2 metadata, so a seed context must be asked
/// for each sinf2 blob; `None` means the account has no usable seed (hiro
/// raises its "not configured" MediaError in that case).
pub fn derive_asset_keys_resolved(
    entries: &[(i32, Vec<u8>)],
    is_video: bool,
    include_subtitles: bool,
    resolve_seed: &dyn Fn(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<BTreeMap<String, TrackKeyMaterial>> {
    let normalized: Vec<(i32, Vec<u8>)> = entries
        .iter()
        .filter(|(_, raw)| !raw.is_empty())
        .cloned()
        .collect();
    if normalized.is_empty() {
        return Err(Error::new("Classic asset contains no sinf2 entries"));
    }
    let mut results = BTreeMap::new();
    for (tid, track, sinf2) in resolve_sinf_tracks(&normalized, is_video) {
        if track == "subtitle" && !include_subtitles {
            continue;
        }
        let seed = resolve_seed(&sinf2)?
            .ok_or_else(|| Error::new(SEED_NOT_CONFIGURED))?;
        let (key, iv, steps) = derive_track_key_iv(&sinf2, &track, &seed)?;
        results.insert(
            track.clone(),
            TrackKeyMaterial {
                track_id: tid,
                track,
                key,
                iv,
                steps,
            },
        );
    }
    if results.is_empty() {
        return Err(Error::new(
            "Classic asset had no supported track sinf2 entries",
        ));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnv1a64(data: &[u8]) -> u64 {
        data.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ *b as u64).wrapping_mul(0x100000001b3)
        })
    }

    fn fnv_words(words: &[[u32; 4]]) -> u64 {
        let mut bytes = Vec::with_capacity(words.len() * 16);
        for row in words {
            for w in row {
                bytes.extend_from_slice(&w.to_be_bytes());
            }
        }
        fnv1a64(&bytes)
    }

    fn fnv_rk88(rk: &[u32; 88]) -> u64 {
        let mut bytes = Vec::with_capacity(352);
        for w in rk {
            bytes.extend_from_slice(&w.to_be_bytes());
        }
        fnv1a64(&bytes)
    }

    fn bytes_pattern(mul: usize, add: usize, len: usize) -> Vec<u8> {
        (0..len).map(|i| ((i * mul + add) & 0xff) as u8).collect()
    }

    #[test]
    fn video_vm_matches_hiro_and_respects_explicit_seed() {
        let seed_a = bytes_pattern(1, 0x30, 384);
        let seed_b = bytes_pattern(1, 0x60, 384);
        let seed_a_512 = bytes_pattern(1, 0x30, 512);
        let iv = bytes_pattern(3, 1, 16);
        let body = bytes_pattern(7, 11, 320);

        let (d98_a, steps) = run_video_vm(&iv, &body, &seed_a).unwrap();
        assert_eq!(steps, 0);
        assert_eq!(fnv1a64(&d98_a), 0x52fcd7059d634e7f);
        let (d98_a_512, _) = run_video_vm(&iv, &body, &seed_a_512).unwrap();
        assert_eq!(d98_a, d98_a_512);
        let (d98_b, _) = run_video_vm(&iv, &body, &seed_b).unwrap();
        assert_eq!(fnv1a64(&d98_b), 0xb413bf2ad6913bec);
        assert_ne!(d98_a, d98_b);

        let eq_rks = vid_derive_rks_eq_words(seed_a.as_slice().try_into().unwrap());
        assert_eq!(fnv_words(&eq_rks), 0xf621382b5d09b1d6);
    }

    #[test]
    fn audio_vm_matches_hiro_and_respects_explicit_seed() {
        let seed_a = bytes_pattern(1, 0x30, 384);
        let seed_b = bytes_pattern(1, 0x60, 384);
        let seed_a_512 = bytes_pattern(1, 0x30, 512);
        let iv = bytes_pattern(5, 2, 16);
        let body = bytes_pattern(3, 29, 320);

        let (rk_a, _) = run_audio_vm(&iv, &body, &seed_a).unwrap();
        assert_eq!(fnv_rk88(&rk_a), 0x4a34ad8b9b8c4049);
        let (rk_a_512, _) = run_audio_vm(&iv, &body, &seed_a_512).unwrap();
        assert_eq!(rk_a, rk_a_512);
        let (rk_b, _) = run_audio_vm(&iv, &body, &seed_b).unwrap();
        assert_eq!(fnv_rk88(&rk_b), 0x88b45773056b3e75);
        assert_ne!(rk_a, rk_b);
    }

    #[test]
    fn text_vm_matches_hiro_and_respects_explicit_seed() {
        let seed_a = bytes_pattern(19, 7, 384);
        let seed_b = bytes_pattern(23, 13, 384);
        let seed_a_512 = {
            let mut v = seed_a.clone();
            v.resize(512, 0);
            v
        };
        let iv = bytes_pattern(7, 3, 16);
        let body = bytes_pattern(11, 5, 320);

        let (rk_a, _) = run_text_vm(&iv, &body, &seed_a).unwrap();
        assert_eq!(fnv_rk88(&rk_a), 0x36e13b1193624ff5);
        let (rk_a_512, _) = run_text_vm(&iv, &body, &seed_a_512).unwrap();
        assert_eq!(rk_a, rk_a_512);
        let (rk_b, _) = run_text_vm(&iv, &body, &seed_b).unwrap();
        assert_eq!(fnv_rk88(&rk_b), 0xb7a594f3891926b5);
        assert_ne!(rk_a, rk_b);
    }

    fn invert_mat8(cols: &[u8; 8]) -> [u8; 8] {
        let mut inv_tbl = [0u8; 256];
        for x in 0..256usize {
            inv_tbl[mat8_apply(cols, x as u8) as usize] = x as u8;
        }
        std::array::from_fn(|b| inv_tbl[1 << b])
    }

    fn m_fwd(m: &[[u8; 8]; 4]) -> [[u8; 8]; 4] {
        std::array::from_fn(|i| invert_mat8(&m[i]))
    }

    #[test]
    fn d98_solver_recovers_key() {
        let key = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
            0xdd, 0xee, 0xff,
        ];
        let dk = aes128_eq_dec_schedule(&key);
        let mf = m_fwd(&VID_M_INV);
        let e_cols: [u8; 8] = std::array::from_fn(|b| {
            (((1u16 << b) << 1) & 0xff) as u8 | ((1u16 << b) >> 7) as u8
        });
        let e_inv = invert_mat8(&e_cols);
        let mut x44 = [[0u32; 4]; 11];
        for r in 0..11 {
            for j in 0..4 {
                x44[r][j] = apply_uniform8(&e_inv, apply_diag8(&mf, dk[r][j]));
            }
        }
        let mut dw = [0u32; 80];
        for (i, w) in dw.iter_mut().enumerate().skip(48) {
            *w = 0xA5A50000u32.wrapping_add((i as u32) * 0x101);
        }
        for r in 0..11 {
            for j in 0..4 {
                let (w0, w1) = d98_pair_indices(r, j);
                dw[w0] = dw[w1] ^ bswap32(x44[r][j] ^ VID_G_MASK[r][j]);
            }
        }
        let mut d98 = [0u8; 320];
        for i in 0..80 {
            d98[4 * i..4 * i + 4].copy_from_slice(&dw[i].to_le_bytes());
        }
        assert_eq!(d98_to_k0(&d98).unwrap(), key);
    }

    #[test]
    fn parses_pkcs7_sinf2_metadata_and_iv() {
        fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if body.len() < 0x80 {
                out.push(body.len() as u8);
            } else if body.len() < 0x100 {
                out.extend([0x81, body.len() as u8]);
            } else {
                out.extend([0x82, (body.len() >> 8) as u8, body.len() as u8]);
            }
            out.extend_from_slice(body);
            out
        }
        let iv: [u8; 16] = bytes_pattern(1, 0x10, 16).try_into().unwrap();
        let uid = [0x11u8, 0x22, 0x33, 0x44, 0x55];
        let meta_seq = tlv(
            0x30,
            &[
                tlv(0x02, b"avc1"),
                tlv(0x02, &uid),
                tlv(0x0c, b"user@example.com"),
                tlv(0x31, &[]),
                tlv(0x04, &iv),
            ]
            .concat(),
        );
        let meta_entry = tlv(
            0x30,
            &[
                tlv(0x02, &[1]),
                tlv(0x02, &[1]),
                tlv(0x04, &meta_seq),
            ]
            .concat(),
        );
        let mut key_block = Vec::new();
        key_block.extend(0x25u32.to_be_bytes());
        key_block.extend([0, 0, 0, 0]);
        key_block.extend(0x01020304u32.to_be_bytes());
        key_block.extend([0u8; 16]);
        key_block.extend([0u8; 320]);
        let key_entry = tlv(
            0x30,
            &[tlv(0x02, &[0x0a]), tlv(0x02, &[1]), tlv(0x04, &key_block)].concat(),
        );
        let inner_set = tlv(0x31, &[meta_entry, key_entry].concat());
        let encap = tlv(
            0x30,
            &[
                tlv(0x06, &PKCS7_DATA_OID),
                tlv(0xa0, &tlv(0x04, &inner_set)),
            ]
            .concat(),
        );
        let signed_data = tlv(0x30, &[tlv(0x02, &[1]), encap].concat());
        let content_info = tlv(
            0x30,
            &[tlv(0x06, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02]), tlv(0xa0, &signed_data)].concat(),
        );
        let mut blob = Vec::new();
        blob.extend(((content_info.len() + 24) as u32).to_be_bytes());
        blob.extend(b"UUID");
        blob.extend([0u8; 16]);
        blob.extend_from_slice(&content_info);

        let meta = parse_sinf2_der_metadata(&blob);
        assert!(meta.is_pkcs7);
        assert_eq!(meta.fourcc.as_deref(), Some(&b"avc1"[..]));
        assert_eq!(meta.user_id, Some(0x1122334455));
        assert_eq!(meta.iv, Some(iv));
        assert_eq!(iv_from_sinf2(&blob).unwrap(), iv);
        assert_eq!(sinf2_key_id(&blob), Some([1, 2, 3, 4]));

        let mut missing_iv = blob.clone();
        let needle = tlv(0x04, &iv);
        let pos = missing_iv
            .windows(needle.len())
            .rposition(|w| w == needle.as_slice())
            .unwrap();
        missing_iv[pos] = 0x05;
        let meta = parse_sinf2_der_metadata(&missing_iv);
        assert!(meta.is_pkcs7);
        assert_eq!(meta.iv, None);
        assert!(iv_from_sinf2(&missing_iv).is_err());
    }

    fn raw_sinf2(tt: u32, iv: &[u8; 16], key_id: [u8; 4]) -> Vec<u8> {
        let mut blob = vec![0u8; 64];
        blob.extend_from_slice(&[0x04, 0x10]);
        blob.extend_from_slice(iv);
        blob.extend_from_slice(&[0u8; 8]);
        blob.extend_from_slice(&[0x04, 0x82, 0x01, 0x5c]);
        blob.extend_from_slice(&tt.to_be_bytes());
        blob.extend([0, 0, 0, 0]);
        blob.extend_from_slice(&key_id);
        blob.extend_from_slice(iv);
        blob.extend([0xabu8; 320]);
        blob.extend_from_slice(&[0x04, 0x10, 0, 0, 0, 0]);
        blob
    }

    #[test]
    fn raw_sinf2_iv_and_track_resolution_match_hiro_rules() {
        let iv: [u8; 16] = bytes_pattern(1, 0x30, 16).try_into().unwrap();
        let blob = raw_sinf2(0x25, &iv, [5, 0, 0, 2]);
        assert_eq!(iv_from_sinf2(&blob).unwrap(), iv);
        assert_eq!(sinf2_track_type(&blob), Some(0x25));
        assert_eq!(sinf2_key_id(&blob), Some([5, 0, 0, 2]));
        let (sinf_iv, body) = parse_video_sinf2(&blob).unwrap();
        assert_eq!(sinf_iv, iv);
        assert_eq!(body, vec![0xabu8; 320]);
        let (outer_iv, audio_sinf_iv, audio_body) = parse_audio_sinf2(&blob).unwrap();
        assert_eq!(outer_iv, iv);
        assert_eq!(audio_sinf_iv, iv);
        assert_eq!(audio_body, [0xabu8; 320]);

        let entries = vec![
            (1, raw_sinf2(0x25, &iv, [5, 0, 0, 6])),
            (2, raw_sinf2(0x23, &iv, [5, 0, 0, 6])),
            (3, raw_sinf2(0x24, &iv, [5, 0, 0, 6])),
        ];
        let resolved: Vec<(i32, String)> = resolve_sinf_tracks(&entries, true)
            .into_iter()
            .map(|(id, track, _)| (id, track))
            .collect();
        assert_eq!(
            resolved,
            vec![
                (1, "video".to_owned()),
                (2, "subtitle".to_owned()),
                (3, "audio".to_owned())
            ]
        );
        let single_audio = vec![(9, raw_sinf2(0x24, &iv, [0; 4]))];
        let resolved = resolve_sinf_tracks(&single_audio, false);
        assert_eq!((resolved[0].0, resolved[0].1.as_str()), (9, "audio"));
        let mismatch = raw_sinf2(0x24, &iv, [0; 4]);
        assert!(derive_video_key_iv(&mismatch, &[0u8; 384]).is_err());
        assert!(derive_track_key_iv(&blob, "audio", &[0u8; 384]).is_err());
        assert!(derive_track_key_iv(&blob, "unknown", &[0u8; 384]).is_err());
        assert!(derive_video_key_iv(&blob, &[0u8; 383]).is_err());
    }

    #[test]
    fn audio_and_text_rk88_decoders_recover_keys() {
        let key = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09,
            0xcf, 0x4f, 0x3c,
        ];
        let sched = aes128_eq_dec_schedule(&key);
        let mf = m_fwd(&AUD_M_INV);
        let mut rk88 = [0u32; 88];
        for r in 0..11usize {
            let g0 = 2 * r;
            let g1 = 2 * r + 1;
            let c_r = 0x13572468u32.wrapping_add((r as u32) * 0x01010101);
            let px_r = 0x99887766u32 ^ ((r as u32) * 0x11111111);
            for j in 0..4 {
                let v0 = apply_diag8(&mf, sched[r][j] ^ c_r);
                rk88[4 * g0 + j] = v0;
                rk88[4 * g1 + j] = v0 ^ px_r;
            }
        }
        assert_eq!(decode_audio_rk88(&rk88).unwrap(), key);

        let key = [
            0x5b, 0x28, 0xad, 0x92, 0x68, 0x03, 0x9f, 0xbf, 0xe4, 0xd3, 0x40, 0x6a, 0x2d,
            0x44, 0xe7, 0xa1,
        ];
        let sched = aes128_eq_dec_schedule(&key);
        let mf = m_fwd(&TEXT_M_INV);
        let order = [
            (14, 21),
            (7, 18),
            (1, 19),
            (2, 13),
            (3, 20),
            (0, 8),
            (6, 17),
            (4, 16),
            (10, 11),
            (9, 12),
            (5, 15),
        ];
        let mut rk88 = [0u32; 88];
        for (r, &(g0, g1)) in order.iter().enumerate() {
            let c_r = 0x2468ACE0u32.wrapping_add((r as u32) * 0x03050709);
            let px_r = 0x55AA33CCu32 ^ ((r as u32) * 0x10203040);
            for j in 0..4 {
                let v0 = apply_diag8(&mf, sched[r][j] ^ c_r);
                rk88[4 * g0 + j] = v0;
                rk88[4 * g1 + j] = v0 ^ px_r;
            }
        }
        assert_eq!(decode_text_rk88(&rk88).unwrap(), key);
    }
}
