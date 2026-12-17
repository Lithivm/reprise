//! sbsync packet generation (708B) and bootstrap packet generation (628B).
//!
//! Rust port of hiro/sbsync.py (AGPL-3.0, reimplemented).

use rand::RngCore;
use sha1::{Digest, Sha1};

use crate::aescrypto::{
    aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad, aes128_ecb_encrypt_block,
};
use crate::{Error, Result};

pub const HEADER_4B: [u8; 4] = [0x04, 0x02, 0x00, 0x01];
pub const MAC_KEY_MASK_20B: [u8; 20] = [
    0x29, 0x8b, 0x81, 0xfb, 0xf2, 0x21, 0x8c, 0xfd, 0xf4, 0xda, 0xfd, 0x4f, 0x09, 0x99, 0x0e,
    0xa5, 0xc6, 0x7a, 0x26, 0xc1,
];
pub const WB3_MASTER_KEY: [u8; 16] = [
    0x7a, 0x95, 0x7c, 0x7b, 0xca, 0x06, 0xe4, 0x62, 0x2d, 0x6c, 0xea, 0xaa, 0xc9, 0x39, 0xc6,
    0x90,
];
pub const INNER_IV_16B: [u8; 16] = [
    0x26, 0xec, 0x5a, 0xf1, 0x2f, 0x71, 0xab, 0x6a, 0xd2, 0x94, 0x3e, 0xae, 0x68, 0x4d, 0xd8,
    0xc3,
];
pub const TLV2_CONST42: [u8; 4] = [0x00, 0x00, 0x00, 0x42];
pub const TLV3_CONST0: [u8; 4] = [0x00, 0x00, 0x00, 0x00];
pub const TLV4_VERSION: [u8; 4] = [0x01, 0x49, 0x00, 0x00];
pub const TLV12_CONST16: [u8; 16] = [
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];
pub const TLV13_CONST12: [u8; 12] = [
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x02,
];
pub const BOOTSTRAP_TLV10: [u8; 17] = [
    0x00, 0x00, 0x00, 0x00, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x0f, 0x10,
];
pub const BOOTSTRAP_TLV13: [u8; 4] = [0; 4];
pub const FSI_EXPIRY_WINDOW_SECONDS: u64 = 30 * 86400;
pub const PROV_BLOB_DEFAULT_LEN: usize = 103;
pub const TLV_COUNT: usize = 14;
pub const SYNC_TYPE_BOOTSTRAP_EXPIRY: u64 = 303;

pub struct TlvTag {
    pub name: &'static str,
    pub tag: [u8; 8],
    pub padded_len: usize,
    pub default_val_len: usize,
}

pub const TLV_TAGS: [TlvTag; TLV_COUNT] = [
    TlvTag {
        name: "sync_type",
        tag: [0x0f, 0xce, 0x65, 0x14, 0xf2, 0xff, 0x48, 0x60],
        padded_len: 16,
        default_val_len: 4,
    },
    TlvTag {
        name: "dsid",
        tag: [0x8e, 0x33, 0x8e, 0xd8, 0xf2, 0x5c, 0x1c, 0xa1],
        padded_len: 16,
        default_val_len: 8,
    },
    TlvTag {
        name: "const_42",
        tag: [0x5f, 0xca, 0xc2, 0xce, 0x0b, 0x03, 0xac, 0x4a],
        padded_len: 16,
        default_val_len: 4,
    },
    TlvTag {
        name: "const_0",
        tag: [0x31, 0xae, 0xc4, 0x9c, 0x4e, 0x24, 0xb1, 0x22],
        padded_len: 16,
        default_val_len: 4,
    },
    TlvTag {
        name: "version_0149",
        tag: [0x99, 0x1c, 0xf0, 0x4a, 0xdd, 0xdb, 0x79, 0x3e],
        padded_len: 16,
        default_val_len: 4,
    },
    TlvTag {
        name: "unix_ts",
        tag: [0x19, 0x12, 0x44, 0xa8, 0x20, 0x46, 0x60, 0x3d],
        padded_len: 16,
        default_val_len: 8,
    },
    TlvTag {
        name: "in_payload_60",
        tag: [0x7c, 0xec, 0x55, 0x8d, 0x74, 0x1c, 0xf3, 0xf5],
        padded_len: 64,
        default_val_len: 60,
    },
    TlvTag {
        name: "nonce_4b",
        tag: [0x2c, 0x23, 0xca, 0xc3, 0xac, 0x54, 0x1d, 0x05],
        padded_len: 16,
        default_val_len: 4,
    },
    TlvTag {
        name: "token_48b",
        tag: [0x9c, 0x89, 0xd5, 0x89, 0x22, 0x4c, 0x9b, 0x38],
        padded_len: 64,
        default_val_len: 48,
    },
    TlvTag {
        name: "field_16b",
        tag: [0x55, 0x81, 0xca, 0xa1, 0xd0, 0xa8, 0x45, 0xb3],
        padded_len: 32,
        default_val_len: 16,
    },
    TlvTag {
        name: "prov_blob_103",
        tag: [0x8a, 0xe0, 0x76, 0xc3, 0xbc, 0xdf, 0xd5, 0xd8],
        padded_len: 112,
        default_val_len: 103,
    },
    TlvTag {
        name: "fsi_expiry",
        tag: [0x38, 0xed, 0x59, 0x84, 0xca, 0x76, 0x52, 0x9d],
        padded_len: 16,
        default_val_len: 8,
    },
    TlvTag {
        name: "const_16b",
        tag: [0xc4, 0x82, 0x73, 0x00, 0x0e, 0x5f, 0x48, 0x95],
        padded_len: 32,
        default_val_len: 16,
    },
    TlvTag {
        name: "const_12b",
        tag: [0xbd, 0xc3, 0x67, 0x84, 0x3c, 0xf5, 0x68, 0x53],
        padded_len: 16,
        default_val_len: 12,
    },
];

fn random_bytes(len: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    buffer
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|delta| delta.as_secs())
        .unwrap_or(0)
}

pub(crate) fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha1::digest(key);
        key_block[..20].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    let ipad: Vec<u8> = key_block.iter().map(|b| b ^ 0x36).collect();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();
    let mut outer = Sha1::new();
    let opad: Vec<u8> = key_block.iter().map(|b| b ^ 0x5c).collect();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest);
    out
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Decode the 36-hex (18-byte) first segment of a 111-character device GUID.
pub fn machine_id18_from_guid(guid: &str) -> Result<[u8; 18]> {
    let trimmed = guid.trim();
    if trimmed.is_empty() {
        return Err(Error::new(
            "guid must be a non-empty string with a 36-hex (18-byte) first segment",
        ));
    }
    let first = trimmed.split('.').next().unwrap_or("");
    if first.len() != 36 {
        return Err(Error::new(format!(
            "guid first segment must be 36 hex chars (18 bytes), got {}",
            first.len()
        )));
    }
    let mut out = [0u8; 18];
    for (idx, chunk) in first.as_bytes().chunks_exact(2).enumerate() {
        let hi = hex_nibble(chunk[0]);
        let lo = hex_nibble(chunk[1]);
        let (Some(hi), Some(lo)) = (hi, lo) else {
            return Err(Error::new("guid first segment is not valid hex"));
        };
        out[idx] = (hi << 4) | lo;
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

/// Derive H(20B), mac_key(20B), and the AES-128 session key raw_k16(16B).
pub fn derive_keys(
    context_12b: &[u8],
    dsid: u64,
    machine_id18: &[u8],
    header_4b: &[u8],
) -> Result<([u8; 20], [u8; 20], [u8; 16])> {
    if header_4b.len() != 4 || machine_id18.len() != 18 || context_12b.len() != 12 {
        return Err(Error::new(
            "header(4B), machine_id18(18B), context(12B) length mismatch",
        ));
    }
    let mut message = Vec::with_capacity(42);
    message.extend_from_slice(header_4b);
    message.extend_from_slice(machine_id18);
    message.extend_from_slice(&dsid.to_be_bytes());
    message.extend_from_slice(context_12b);
    let digest = Sha1::digest(&message);
    let mut h20 = [0u8; 20];
    h20.copy_from_slice(&digest);
    let mut mac_key = [0u8; 20];
    for idx in 0..20 {
        mac_key[idx] = h20[idx] ^ MAC_KEY_MASK_20B[idx];
    }
    let mut h16 = [0u8; 16];
    h16.copy_from_slice(&h20[..16]);
    let raw_k16 = aes128_ecb_encrypt_block(&WB3_MASTER_KEY, &h16);
    Ok((h20, mac_key, raw_k16))
}

pub struct PlaintextOptions<'a> {
    pub timestamp: Option<u64>,
    pub nonce4: Option<&'a [u8]>,
    pub tlv8: Option<&'a [u8]>,
    pub tlv9: Option<&'a [u8]>,
    pub tlv10: Option<&'a [u8]>,
    pub tlv11: Option<&'a [u8]>,
    pub tlv12: Option<&'a [u8]>,
    pub tlv13: Option<&'a [u8]>,
    pub tlv_pads: Option<&'a [Vec<u8>]>,
}

impl Default for PlaintextOptions<'_> {
    fn default() -> Self {
        Self {
            timestamp: None,
            nonce4: None,
            tlv8: None,
            tlv9: None,
            tlv10: None,
            tlv11: None,
            tlv12: None,
            tlv13: None,
            tlv_pads: None,
        }
    }
}

fn assemble_tlvs(
    values: &[&[u8]],
    tlv_pads: Option<&[Vec<u8>]>,
    bootstrap: bool,
) -> Result<Vec<u8>> {
    if let Some(pads) = tlv_pads {
        if pads.len() != TLV_COUNT {
            return Err(Error::new(format!(
                "tlv_pads must have 14 entries, got {}",
                pads.len()
            )));
        }
    }
    let mut plain = Vec::with_capacity(if bootstrap { 592 } else { 672 });
    for (idx, value) in values.iter().enumerate() {
        let spec = &TLV_TAGS[idx];
        let plen = if bootstrap && idx == 10 {
            32
        } else {
            spec.padded_len
        };
        let vlen = value.len();
        if vlen > plen {
            return Err(Error::new(format!(
                "TLV #{idx} value length {vlen} exceeds plen {plen}"
            )));
        }
        let pad_len = plen - vlen;
        plain.extend_from_slice(&spec.tag);
        plain.extend_from_slice(&(plen as u32).to_be_bytes());
        plain.extend_from_slice(&(vlen as u32).to_be_bytes());
        plain.extend_from_slice(value);
        match tlv_pads {
            Some(pads) => {
                let pad = &pads[idx];
                if pad.len() != pad_len {
                    return Err(Error::new(format!(
                        "TLV #{idx} pad length mismatch: expected {pad_len}, got {}",
                        pad.len()
                    )));
                }
                plain.extend_from_slice(pad);
            }
            None => plain.extend_from_slice(&random_bytes(pad_len)),
        }
    }
    Ok(plain)
}

/// Assemble the 14-TLV 672-byte plaintext.
pub fn build_plaintext_672(
    dsid: u64,
    sync_type: u64,
    in60: &[u8],
    options: &PlaintextOptions<'_>,
) -> Result<Vec<u8>> {
    if in60.len() != 60 {
        return Err(Error::new(format!(
            "in60 must be 60 bytes, got {}",
            in60.len()
        )));
    }
    let ts = options.timestamp.unwrap_or_else(now_seconds);
    let n4 = options
        .nonce4
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(4));
    let t8 = options
        .tlv8
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(48));
    let t9 = match options.tlv9 {
        Some(v) => v.to_vec(),
        None => {
            let mut buf = Vec::with_capacity(16);
            buf.extend_from_slice(&0u64.to_be_bytes());
            buf.extend_from_slice(&ts.to_be_bytes());
            buf
        }
    };
    let t10 = options
        .tlv10
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(PROV_BLOB_DEFAULT_LEN));
    let expiry_ts = if sync_type == SYNC_TYPE_BOOTSTRAP_EXPIRY {
        ts
    } else {
        ts + FSI_EXPIRY_WINDOW_SECONDS
    };
    let t11 = options
        .tlv11
        .map(|v| v.to_vec())
        .unwrap_or_else(|| expiry_ts.to_be_bytes().to_vec());
    let t12 = options.tlv12.map(|v| v.to_vec()).unwrap_or_else(|| TLV12_CONST16.to_vec());
    let t13 = options.tlv13.map(|v| v.to_vec()).unwrap_or_else(|| TLV13_CONST12.to_vec());
    if n4.len() != 4 {
        return Err(Error::new(format!(
            "nonce4 must be 4 bytes, got {}",
            n4.len()
        )));
    }
    if t8.len() != 48 {
        return Err(Error::new(format!("tlv8 must be 48 bytes, got {}", t8.len())));
    }
    if t9.len() != 16 {
        return Err(Error::new(format!("tlv9 must be 16 bytes, got {}", t9.len())));
    }
    if t10.is_empty() || t10.len() > 112 {
        return Err(Error::new(format!(
            "tlv10 length must be in 1..112, got {}",
            t10.len()
        )));
    }
    if t11.len() != 8 {
        return Err(Error::new(format!(
            "tlv11 must be 8 bytes, got {}",
            t11.len()
        )));
    }
    if t12.len() != 16 {
        return Err(Error::new(format!(
            "tlv12 must be 16 bytes, got {}",
            t12.len()
        )));
    }
    if t13.is_empty() || t13.len() > 16 {
        return Err(Error::new(format!(
            "tlv13 length must be in 1..16, got {}",
            t13.len()
        )));
    }

    let sync_type_bytes = (sync_type as u32).to_be_bytes();
    let dsid_bytes = dsid.to_be_bytes();
    let ts_bytes = ts.to_be_bytes();
    let values: Vec<&[u8]> = vec![
        &sync_type_bytes,
        &dsid_bytes,
        &TLV2_CONST42,
        &TLV3_CONST0,
        &TLV4_VERSION,
        &ts_bytes,
        in60,
        &n4,
        &t8,
        &t9,
        &t10,
        &t11,
        &t12,
        &t13,
    ];
    let plain = assemble_tlvs(&values, options.tlv_pads, false)?;
    if plain.len() != 672 {
        return Err(Error::new(format!("plain length={}", plain.len())));
    }
    Ok(plain)
}

/// Assemble the 14-TLV 592-byte bootstrap plaintext.
pub fn build_bootstrap_plaintext_592(
    dsid: u64,
    sync_type: u64,
    in60: &[u8],
    options: &PlaintextOptions<'_>,
) -> Result<Vec<u8>> {
    if in60.len() != 60 {
        return Err(Error::new(format!(
            "in60 must be 60 bytes, got {}",
            in60.len()
        )));
    }
    let ts = options.timestamp.unwrap_or_else(now_seconds);
    let n4 = options
        .nonce4
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(4));
    let t8 = options
        .tlv8
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(48));
    if n4.len() != 4 {
        return Err(Error::new(format!(
            "nonce4 must be 4 bytes, got {}",
            n4.len()
        )));
    }
    if t8.len() != 48 {
        return Err(Error::new(format!("tlv8 must be 48 bytes, got {}", t8.len())));
    }
    let sync_type_bytes = (sync_type as u32).to_be_bytes();
    let dsid_bytes = dsid.to_be_bytes();
    let ts_bytes = ts.to_be_bytes();
    let zeros16 = [0u8; 16];
    let zeros8 = [0u8; 8];
    let values: Vec<&[u8]> = vec![
        &sync_type_bytes,
        &dsid_bytes,
        &TLV2_CONST42,
        &TLV3_CONST0,
        &TLV4_VERSION,
        &ts_bytes,
        in60,
        &n4,
        &t8,
        &zeros16,
        &BOOTSTRAP_TLV10,
        &zeros8,
        &TLV12_CONST16,
        &BOOTSTRAP_TLV13,
    ];
    let plain = assemble_tlvs(&values, options.tlv_pads, true)?;
    if plain.len() != 592 {
        return Err(Error::new(format!("plain length={}", plain.len())));
    }
    Ok(plain)
}

fn seal_sbsync(plain: &[u8], dsid: u64, machine_id18: &[u8], context: &[u8]) -> Result<Vec<u8>> {
    if context.len() != 12 {
        return Err(Error::new(format!(
            "context must be 12 bytes, got {}",
            context.len()
        )));
    }
    if plain.len() % 16 != 0 {
        return Err(Error::new(format!(
            "sbsync plaintext must be 16-byte aligned, got {}",
            plain.len()
        )));
    }
    let (_, mac_key, raw_k16) = derive_keys(context, dsid, machine_id18, &HEADER_4B)?;
    let ciphertext = aes128_cbc_encrypt_nopad(&raw_k16, &INNER_IV_16B, plain)?;
    let mut body = Vec::with_capacity(16 + ciphertext.len());
    body.extend_from_slice(&HEADER_4B);
    body.extend_from_slice(context);
    body.extend_from_slice(&ciphertext);
    let mac20 = hmac_sha1(&mac_key, &body);
    body.extend_from_slice(&mac20);
    Ok(body)
}

pub struct SbsyncOptions<'a> {
    pub context: Option<&'a [u8]>,
    pub bootstrap: bool,
    pub plain: PlaintextOptions<'a>,
}

impl Default for SbsyncOptions<'_> {
    fn default() -> Self {
        Self {
            context: None,
            bootstrap: false,
            plain: PlaintextOptions::default(),
        }
    }
}

/// Build a 708-byte sbsync packet (or 628-byte bootstrap packet when `bootstrap`).
pub fn generate_sbsync(
    dsid: u64,
    sync_type: u64,
    in60: &[u8],
    machine_id18: &[u8],
    options: &SbsyncOptions<'_>,
) -> Result<Vec<u8>> {
    let ctx = options
        .context
        .map(|v| v.to_vec())
        .unwrap_or_else(|| random_bytes(12));
    let plain = if options.bootstrap {
        build_bootstrap_plaintext_592(dsid, sync_type, in60, &options.plain)?
    } else {
        build_plaintext_672(dsid, sync_type, in60, &options.plain)?
    };
    let packet = seal_sbsync(&plain, dsid, machine_id18, &ctx)?;
    let expected = if options.bootstrap { 628 } else { 708 };
    if packet.len() != expected {
        return Err(Error::new(format!(
            "unexpected sbsync packet length {}",
            packet.len()
        )));
    }
    Ok(packet)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SbsyncTlv {
    pub idx: usize,
    pub name: &'static str,
    pub tag_ok: bool,
    pub plen_ok: bool,
    pub vlen_default_ok: bool,
    pub plen: u32,
    pub vlen: u32,
    pub val: Vec<u8>,
    pub pad: Vec<u8>,
}

fn parse_plaintext_tlvs(plain: &[u8], bootstrap: bool) -> Result<Vec<SbsyncTlv>> {
    let mut out = Vec::with_capacity(TLV_COUNT);
    let mut off = 0usize;
    for (idx, spec) in TLV_TAGS.iter().enumerate() {
        if off + 16 > plain.len() {
            return Err(Error::new(format!(
                "TLV #{idx} header exceeds {}B plaintext at offset {off}",
                plain.len()
            )));
        }
        let tag = &plain[off..off + 8];
        let plen = u32::from_be_bytes(plain[off + 8..off + 12].try_into().unwrap());
        let vlen = u32::from_be_bytes(plain[off + 12..off + 16].try_into().unwrap());
        let plen_usize = plen as usize;
        let vlen_usize = vlen as usize;
        if vlen > plen || off + 16 + plen_usize > plain.len() {
            return Err(Error::new(format!(
                "TLV #{idx} invalid lengths plen={plen} vlen={vlen} at offset {off}"
            )));
        }
        let val = plain[off + 16..off + 16 + vlen_usize].to_vec();
        let pad = plain[off + 16 + vlen_usize..off + 16 + plen_usize].to_vec();
        let exp_plen = if bootstrap && idx == 10 {
            32
        } else {
            spec.padded_len
        };
        let mut exp_vlen = spec.default_val_len;
        if bootstrap {
            if idx == 10 {
                exp_vlen = BOOTSTRAP_TLV10.len();
            } else if idx == 13 {
                exp_vlen = BOOTSTRAP_TLV13.len();
            }
        }
        out.push(SbsyncTlv {
            idx,
            name: spec.name,
            tag_ok: tag == spec.tag,
            plen_ok: plen_usize == exp_plen,
            vlen_default_ok: vlen_usize == exp_vlen,
            plen,
            vlen,
            val,
            pad,
        });
        off += 16 + plen_usize;
    }
    if off != plain.len() {
        return Err(Error::new(format!("TLV total offset mismatch: {off}")));
    }
    Ok(out)
}

/// Parse the 14 TLVs from a 672-byte sbsync plaintext.
pub fn parse_plaintext_672(plain_672b: &[u8]) -> Result<Vec<SbsyncTlv>> {
    if plain_672b.len() != 672 {
        return Err(Error::new(format!(
            "plain_672b must be 672 bytes, got {}",
            plain_672b.len()
        )));
    }
    parse_plaintext_tlvs(plain_672b, false)
}

/// Parse the 14 TLVs from a 592-byte bootstrap plaintext.
pub fn parse_bootstrap_plaintext_592(plain_592b: &[u8]) -> Result<Vec<SbsyncTlv>> {
    if plain_592b.len() != 592 {
        return Err(Error::new(format!(
            "plain_592b must be 592 bytes, got {}",
            plain_592b.len()
        )));
    }
    parse_plaintext_tlvs(plain_592b, true)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecryptedSbsync {
    pub header_ok: bool,
    pub mac_ok: bool,
    pub context: Vec<u8>,
    pub h20: [u8; 20],
    pub mac_key: [u8; 20],
    pub raw_k16: [u8; 16],
    pub plaintext: Vec<u8>,
    pub tlvs: Vec<SbsyncTlv>,
}

/// Verify the MAC and decrypt a 628/708-byte sbsync packet into its 14 TLV entries.
pub fn decrypt_sbsync(packet: &[u8], dsid: u64, machine_id18: &[u8]) -> Result<DecryptedSbsync> {
    if packet.len() != 628 && packet.len() != 708 {
        return Err(Error::new(format!(
            "packet must be 628 or 708 bytes, got {}",
            packet.len()
        )));
    }
    let bootstrap = packet.len() == 628;
    let hdr = &packet[..4];
    let ctx = &packet[4..16];
    let ct = &packet[16..packet.len() - 20];
    let mac20 = &packet[packet.len() - 20..];
    let (h20, mac_key, raw_k16) = derive_keys(ctx, dsid, machine_id18, hdr)?;
    let exp_mac = hmac_sha1(&mac_key, &packet[..packet.len() - 20]);
    let mac_ok = constant_time_eq(&exp_mac, mac20);
    let plaintext = aes128_cbc_decrypt_nopad(&raw_k16, &INNER_IV_16B, ct)?;
    let tlvs = if mac_ok {
        parse_plaintext_tlvs(&plaintext, bootstrap)?
    } else {
        parse_plaintext_tlvs(&plaintext, bootstrap).unwrap_or_default()
    };
    Ok(DecryptedSbsync {
        header_ok: hdr == HEADER_4B,
        mac_ok,
        context: ctx.to_vec(),
        h20,
        mac_key,
        raw_k16,
        plaintext,
        tlvs,
    })
}
