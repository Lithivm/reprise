//! Closed-form builders for the remaining SPC TLLV fields and the padding layout
//! (Kotone `fields.py` port, MIT).

use rand::RngCore;
use sha1::{Digest, Sha1};

use crate::aescrypto::{aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad};
use crate::bail;
use crate::container;
use crate::error::Result;
use crate::tllv::{self, Gap, PaddingBlockSpec, StreamLayout, ALL_SEMANTIC_TAGS};

pub const K_EXT: [u8; 16] = [
    0xf7, 0x15, 0xc8, 0xfe, 0xbb, 0x21, 0x24, 0x3c, 0x64, 0xc4, 0x56, 0x13, 0xcf, 0x92, 0x42, 0xd5,
];
pub const IV_EXT: [u8; 16] = [
    0x3a, 0x27, 0xb2, 0x0f, 0xcb, 0x62, 0x67, 0x5a, 0xf4, 0x9a, 0x43, 0xa8, 0x79, 0x17, 0x8f, 0x67,
];
pub const RK10_EXT: [u8; 16] = [
    0xd9, 0x26, 0x3c, 0x66, 0x8e, 0xa6, 0x05, 0xad, 0x5a, 0x28, 0xca, 0x07, 0x68, 0xa4, 0xcd, 0x41,
];

pub const EXT_AUTH_CONST8: [u8; 8] = [0x0a, 0x0e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06];
pub const EXT_AUTH_TAIL_LEN_BE: [u8; 4] = [0, 0, 0, 32];

fn check_len(value: &[u8], size: usize, name: &str) -> Result<()> {
    if value.len() != size {
        bail!("{name} must be {size} bytes, got {}", value.len());
    }
    Ok(())
}

/// Build the 80-byte encrypted ExtDeviceAuthBlock[8:88] body.
///
/// Plaintext layout (80 B = 5 x 16 B):
/// `[0:16] nonce16 | [16:24] const8 | [24:44] certHash(SHA-1 leaf) | [44:48] tail_len(32) | [48:80] tail32`
/// then AES-128-CBC(K_EXT, IV_EXT).
pub fn build_ext_device_auth_body(
    cert_der: &[u8],
    nonce16: Option<&[u8]>,
    tail32: Option<&[u8]>,
    rng: &mut impl RngCore,
) -> Result<[u8; 80]> {
    let cert_hash = container::cert_sha1(cert_der)?;
    let nonce: Vec<u8> = match nonce16 {
        Some(v) => v.to_vec(),
        None => {
            let mut b = vec![0u8; 16];
            rng.fill_bytes(&mut b);
            b
        }
    };
    let tail: Vec<u8> = match tail32 {
        Some(v) => v.to_vec(),
        None => {
            let mut b = vec![0u8; 32];
            rng.fill_bytes(&mut b);
            b
        }
    };
    check_len(&nonce, 16, "nonce16")?;
    check_len(&tail, 32, "tail32")?;

    let mut pt = Vec::with_capacity(80);
    pt.extend_from_slice(&nonce);
    pt.extend_from_slice(&EXT_AUTH_CONST8);
    pt.extend_from_slice(&cert_hash);
    pt.extend_from_slice(&EXT_AUTH_TAIL_LEN_BE);
    pt.extend_from_slice(&tail);
    let ct = aes128_cbc_encrypt_nopad(&K_EXT, &IV_EXT, &pt)?;
    let mut out = [0u8; 80];
    out.copy_from_slice(&ct);
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtDeviceAuthCheck {
    pub valid: bool,
    pub const8_ok: bool,
    pub tail_len_ok: bool,
    pub cert_hash_ok: Option<bool>,
    pub nonce16: [u8; 16],
    pub const8: [u8; 8],
    pub cert_hash: [u8; 20],
    pub tail_len: u32,
    pub tail32: [u8; 32],
}

/// Decrypt and validate an 80-byte ExtDeviceAuthBlock body.
pub fn decrypt_ext_device_auth_body(
    body80: &[u8],
    expected_cert_der: Option<&[u8]>,
) -> Result<ExtDeviceAuthCheck> {
    check_len(body80, 80, "ExtDeviceAuthBlock body")?;
    let pt = aes128_cbc_decrypt_nopad(&K_EXT, &IV_EXT, body80)?;
    let mut nonce16 = [0u8; 16];
    let mut const8 = [0u8; 8];
    let mut cert_hash = [0u8; 20];
    let mut tail32 = [0u8; 32];
    nonce16.copy_from_slice(&pt[0..16]);
    const8.copy_from_slice(&pt[16..24]);
    cert_hash.copy_from_slice(&pt[24..44]);
    let tail_len = u32::from_be_bytes(pt[44..48].try_into().expect("4 bytes"));
    tail32.copy_from_slice(&pt[48..80]);

    let const8_ok = const8 == EXT_AUTH_CONST8;
    let tail_len_ok = tail_len == 32;
    let cert_hash_ok = match expected_cert_der {
        Some(der) => {
            let expected = container::cert_sha1(der)?;
            Some(cert_hash == expected)
        }
        None => None,
    };
    Ok(ExtDeviceAuthCheck {
        valid: const8_ok && tail_len_ok && cert_hash_ok.unwrap_or(true),
        const8_ok,
        tail_len_ok,
        cert_hash_ok,
        nonce16,
        const8,
        cert_hash,
        tail_len,
        tail32,
    })
}

/// Build the 40-byte OfflineSync value: 4-byte version 0 + 36 random bytes.
pub fn build_offline_sync_value(body36: Option<&[u8]>, rng: &mut impl RngCore) -> Result<Vec<u8>> {
    let body: Vec<u8> = match body36 {
        Some(v) => v.to_vec(),
        None => {
            let mut b = vec![0u8; 36];
            rng.fill_bytes(&mut b);
            b
        }
    };
    check_len(&body, 36, "OfflineSync[4:40]")?;
    let mut out = Vec::with_capacity(40);
    out.extend_from_slice(&tllv::CONST_OFFLINE_SYNC_VERSION);
    out.extend_from_slice(&body);
    Ok(out)
}

fn rand_u8(rng: &mut impl RngCore) -> u8 {
    let mut b = [0u8; 1];
    rng.fill_bytes(&mut b);
    b[0]
}

/// Sample semantic TLLV tail padding length.
///
/// `extra_blocks = r % 12`; `pad_len = (16 - vlen % 16) + 16 * extra_blocks`.
pub fn sample_semantic_pad_len(vlen: usize, rng: &mut impl RngCore) -> usize {
    let extra_blocks = (rand_u8(rng) % 12) as usize;
    let base_pad = 16 - (vlen % 16);
    base_pad + 16 * extra_blocks
}

/// Sample `(total, vlen)` pairs for one inter-semantic gap.
pub fn sample_gap_decoys(rng: &mut impl RngCore) -> Vec<(u32, u32)> {
    let budget_blocks = (rand_u8(rng) % 25) as usize;
    if budget_blocks < 2 {
        return Vec::new();
    }
    let rem = (rand_u8(rng) % 16) as u32;
    let mut rem_blocks = budget_blocks;
    let mut out = Vec::new();
    while rem_blocks >= 2 {
        let max_body = rem_blocks - 1;
        let total_blocks = if rem_blocks <= 3 {
            max_body
        } else {
            let r = rand_u8(rng) as usize;
            let mut k = 1 + (r % max_body);
            if rem_blocks - (1 + k) == 1 {
                k = max_body;
            }
            k
        };
        let vlen_blocks = (rand_u8(rng) % total_blocks as u8) as u32;
        let total = (total_blocks * 16) as u32;
        let vlen = vlen_blocks * 16 + rem;
        out.push((total, vlen));
        rem_blocks -= 1 + total_blocks;
    }
    out
}

/// Build a complete `StreamLayout` for all 19 semantic TLLVs + 20 gaps (`gap[00]` always empty),
/// guaranteeing at least 5 PaddingDecoy blocks before ReturnRequest.
pub fn sample_default_layout(key_uri_len: usize, rng: &mut impl RngCore) -> StreamLayout {
    let sem_vlens: [usize; 19] = [
        20,            // 00 SecurityLevelReport
        16,            // 01 AntiReplaySeed
        key_uri_len,   // 02 AssetID
        8,             // 03 TransactionID
        4,             // 04 ProtocolVersionUsed
        4,             // 05 ProtocolVersionsSupported
        16,            // 06 ExtClientVersion
        88,            // 07 ExtDeviceAuthBlock
        64,            // 08 ReturnRequest (3 fixed + 5 decoys)
        8,             // 09 StreamingIndicator
        8,             // 10 ExtBuildCapability
        16,            // 11 MediaPlaybackState
        8,             // 12 ExtSessionNonce
        40,            // 13 OfflineSync
        16,            // 14 ClientCapabilities
        16,            // 15 DeviceInfo
        16,            // 16 SessionKeyR1Integrity
        112,           // 17 SessionKeyR1
        21,            // 18 R2
    ];
    let mut semantic_totals = std::collections::HashMap::new();
    let mut gaps_before: Vec<Gap> = vec![Gap::Blocks(Vec::new())];
    let mut pads_before_rr = 0usize;
    let mut tail_gap = Vec::new();

    for (sem_idx, (&tag, &vl)) in ALL_SEMANTIC_TAGS.iter().zip(sem_vlens.iter()).enumerate() {
        let pad_len = sample_semantic_pad_len(vl, rng) as u32;
        semantic_totals.insert(tag, vl as u32 + pad_len);
        let mut gap_pads = sample_gap_decoys(rng);
        if sem_idx == 7 {
            while pads_before_rr + gap_pads.len() < 5 {
                let extra = sample_gap_decoys(rng);
                if extra.is_empty() {
                    let rem = (rand_u8(rng) % 16) as u32;
                    gap_pads.push((32, rem));
                } else {
                    gap_pads.extend(extra);
                }
            }
        }
        let specs: Vec<PaddingBlockSpec> = gap_pads
            .into_iter()
            .map(|(total, vlen)| PaddingBlockSpec {
                total,
                vlen,
                tag: None,
            })
            .collect();
        if sem_idx < 18 {
            pads_before_rr += if sem_idx < 8 { specs.len() } else { 0 };
            gaps_before.push(Gap::Blocks(specs));
        } else {
            tail_gap = specs;
        }
    }

    StreamLayout {
        semantic_totals,
        gaps_before,
        tail_gap: Gap::Blocks(tail_gap),
        return_request_decoy_count: 5,
        include_segment2: true,
        truncate_to_bytes: None,
        raw_gap_fill_byte: None,
    }
}

/// SHA-1 helper exposed for tests.
pub fn sha1_20(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}
