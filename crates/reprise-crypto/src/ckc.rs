//! Offline Content Key Context (CKC) container, TLV slab parsing, and key unwrap.

use sha1::{Digest, Sha1};

use crate::aescrypto::{
    aes128_cbc_decrypt_nopad, aes128_ecb_decrypt_block, aes128_ecb_encrypt_block,
};
use crate::bail;
use crate::error::Result;

pub const TAG_R1: u64 = 0xEA74_C464_5D5E_FEE9;
pub const TAG_ENCRYPTED_CK: u64 = 0x58B3_8165_AF0E_3D5A;
pub const TAG_EXTENDED_CK: u64 = 0x657F_8B8D_A628_EF83;
pub const TAG_SESSION_KEY_VERSION_USED: u64 = 0x42CA_089E_8E9F_A924;
pub const TAG_DURATION_CK: u64 = 0x47AC_F6A4_18CD_091A;
pub const TAG_HDCP: u64 = 0x2E52_F153_0D8D_DB4A;
pub const TAG_SECURITY_LEVEL_REQUIRED: u64 = 0x644C_B1DA_C031_3250;
pub const TAG_OFFLINE_KEY: u64 = 0x6375_D972_7060_218C;

pub const SESSION_KEY_GENERIC: u64 = 0x182B_0BB9_F373_83D1;
pub const SESSION_KEY_VIDEO: u64 = 0x02A6_9D25_F4B9_4C7C;

pub const HDCP_NOT_REQUIRED: u64 = 0xEF72_894C_A789_5B78;
pub const HDCP_TYPE_0: u64 = 0x4079_1AC7_8BD5_C571;
pub const HDCP_TYPE_1: u64 = 0x285A_0863_BBA8_E1D3;

pub const SECURITY_LEVEL_AUDIO: u64 = 0x17D9_9D57_4EED_567D;
pub const SECURITY_LEVEL_BASELINE: u64 = 0x32F0_0049_66A5_C4F8;
pub const SECURITY_LEVEL_MAIN: u64 = 0x4E7F_D924_21D5_88B4;

pub const EXTENDED_CK_PRIMARY_LEN: u32 = 0x20;
pub const EXTENDED_CK_HEADER_LEN: usize = 32;
pub const HEADER_LEN: usize = 28;
pub const SLAB_HEADER_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CkcMessage {
    pub version: u32,
    pub reserved: u32,
    pub iv: [u8; 16],
    pub payload: Vec<u8>,
}

impl CkcMessage {
    pub fn payload_len(&self) -> usize {
        self.payload.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slab {
    pub tag: u64,
    pub value: Vec<u8>,
    pub total: u32,
}

impl Slab {
    pub fn known_name(&self) -> Option<&'static str> {
        known_slab_name(self.tag)
    }
}

pub fn known_slab_name(tag: u64) -> Option<&'static str> {
    match tag {
        TAG_R1 => Some("R1"),
        TAG_ENCRYPTED_CK => Some("EncryptedCK"),
        TAG_EXTENDED_CK => Some("ExtendedCK"),
        TAG_SESSION_KEY_VERSION_USED => Some("SessionKeyVersionUsed"),
        TAG_DURATION_CK => Some("DurationCK"),
        TAG_HDCP => Some("HDCPEnforcement"),
        TAG_SECURITY_LEVEL_REQUIRED => Some("SecurityLevelRequired"),
        TAG_OFFLINE_KEY => Some("OfflineKey"),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionKeyVersionInfo {
    pub version: u32,
    pub reserved: u32,
    pub value: u64,
}

impl SessionKeyVersionInfo {
    pub fn kind(&self) -> String {
        match self.value {
            SESSION_KEY_GENERIC => "generic".to_owned(),
            SESSION_KEY_VIDEO => "video".to_owned(),
            other => format!("0x{other:x}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtendedCkPayload {
    pub primary_len: u32,
    pub extended_len: u32,
    pub content_iv: [u8; 16],
    pub wrapped_key: [u8; 16],
    pub header_version: u32,
    pub header_magic: u32,
    pub header_extra: [u8; 24],
    pub extended_blob: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CkcMetadata {
    pub key_format_tag: Option<u64>,
    pub session_key_version: Option<SessionKeyVersionInfo>,
    pub hdcp_level: Option<String>,
    pub security_level_required: Option<String>,
    pub extended_ck: Option<ExtendedCkPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CkcKey {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub r1: Vec<u8>,
    pub slabs: Vec<Slab>,
}

fn be32(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(data[off..off + 4].try_into().expect("4 bytes"))
}

fn be64(data: &[u8], off: usize) -> u64 {
    u64::from_be_bytes(data[off..off + 8].try_into().expect("8 bytes"))
}

pub fn parse_session_key_version(value: &[u8]) -> Result<SessionKeyVersionInfo> {
    if value.len() != 16 {
        bail!("SessionKeyVersionUsed must be 16 bytes, got {}", value.len());
    }
    Ok(SessionKeyVersionInfo {
        version: be32(value, 0),
        reserved: be32(value, 4),
        value: be64(value, 8),
    })
}

pub fn parse_extended_ck(value: &[u8]) -> Result<ExtendedCkPayload> {
    if value.len() < 8 + EXTENDED_CK_PRIMARY_LEN as usize + EXTENDED_CK_HEADER_LEN {
        bail!("ExtendedCK block is truncated (length={})", value.len());
    }
    let primary_len = be32(value, 0);
    let extended_len = be32(value, 4);
    if primary_len != EXTENDED_CK_PRIMARY_LEN {
        bail!("ExtendedCK primary block length must be 32 bytes, got {primary_len}");
    }
    let expected_len = 8 + primary_len as usize + EXTENDED_CK_HEADER_LEN + extended_len as usize;
    if value.len() != expected_len {
        bail!(
            "ExtendedCK length does not match declared header sizes (declared={expected_len}, actual={})",
            value.len()
        );
    }
    let mut content_iv = [0u8; 16];
    content_iv.copy_from_slice(&value[8..24]);
    let mut wrapped_key = [0u8; 16];
    wrapped_key.copy_from_slice(&value[24..40]);
    let mut header_extra = [0u8; 24];
    header_extra.copy_from_slice(&value[48..72]);
    Ok(ExtendedCkPayload {
        primary_len,
        extended_len,
        content_iv,
        wrapped_key,
        header_version: be32(value, 40),
        header_magic: be32(value, 44),
        header_extra,
        extended_blob: value[72..72 + extended_len as usize].to_vec(),
    })
}

fn hdcp_name(value: u64) -> String {
    match value {
        HDCP_NOT_REQUIRED => "none".to_owned(),
        HDCP_TYPE_0 => "type-0".to_owned(),
        HDCP_TYPE_1 => "type-1".to_owned(),
        other => format!("0x{other:x}"),
    }
}

fn security_level_name(value: u64) -> String {
    match value {
        SECURITY_LEVEL_AUDIO => "audio".to_owned(),
        SECURITY_LEVEL_BASELINE => "baseline".to_owned(),
        SECURITY_LEVEL_MAIN => "main".to_owned(),
        other => format!("0x{other:x}"),
    }
}

/// Extract structured key-format, session-key, HDCP, and security-level metadata from CKC slabs.
pub fn inspect_ckc_slabs(slabs: &[Slab]) -> Result<CkcMetadata> {
    let find = |tag: u64| slabs.iter().rev().find(|slab| slab.tag == tag);

    let has_encrypted = find(TAG_ENCRYPTED_CK).is_some();
    let extended_slab = find(TAG_EXTENDED_CK);
    let (key_format_tag, extended_ck) = if has_encrypted {
        (Some(TAG_ENCRYPTED_CK), None)
    } else if let Some(slab) = extended_slab {
        (Some(TAG_EXTENDED_CK), Some(parse_extended_ck(&slab.value)?))
    } else {
        (None, None)
    };

    let session_key_version = find(TAG_SESSION_KEY_VERSION_USED)
        .map(|slab| parse_session_key_version(&slab.value))
        .transpose()?;

    let hdcp_level = find(TAG_HDCP)
        .filter(|slab| slab.value.len() == 16)
        .map(|slab| hdcp_name(be64(&slab.value, 0)));

    let security_level_required = find(TAG_SECURITY_LEVEL_REQUIRED)
        .filter(|slab| slab.value.len() == 16)
        .map(|slab| security_level_name(be64(&slab.value, 8)));

    Ok(CkcMetadata {
        key_format_tag,
        session_key_version,
        hdcp_level,
        security_level_required,
        extended_ck,
    })
}

/// Parse a binary CKC message header.
pub fn parse_ckc(data: &[u8]) -> Result<CkcMessage> {
    if data.len() < HEADER_LEN {
        bail!("CKC is shorter than its header (length={})", data.len());
    }
    let version = be32(data, 0);
    let reserved = be32(data, 4);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&data[8..24]);
    let payload_len = be32(data, 24);
    if payload_len % 16 != 0 {
        bail!("CKC payload is not 16-byte aligned (payload_len={payload_len})");
    }
    let expected = HEADER_LEN + payload_len as usize;
    if data.len() != expected {
        bail!(
            "CKC length does not match its declared payload (declared={expected}, actual={})",
            data.len()
        );
    }
    Ok(CkcMessage {
        version,
        reserved,
        iv,
        payload: data[HEADER_LEN..].to_vec(),
    })
}

/// Parse a decrypted CKC payload buffer into TLV slabs.
pub fn parse_slabs(buffer: &[u8]) -> Result<Vec<Slab>> {
    let mut slabs = Vec::new();
    let mut offset = 0usize;
    while offset < buffer.len() {
        if buffer.len() - offset < SLAB_HEADER_LEN {
            bail!("truncated TLV header at offset {offset}");
        }
        let tag = be64(buffer, offset);
        let total = be32(buffer, offset + 8);
        let vlen = be32(buffer, offset + 12);
        if total % 16 != 0 {
            bail!("TLV total is not 16-byte aligned (tag=0x{tag:016x}, total={total})");
        }
        if vlen > total {
            bail!("TLV value is longer than its block (tag=0x{tag:016x}, vlen={vlen}, total={total})");
        }
        let end = offset + SLAB_HEADER_LEN + total as usize;
        if end > buffer.len() {
            bail!("TLV overruns the buffer (tag=0x{tag:016x}, offset={offset})");
        }
        slabs.push(Slab {
            tag,
            value: buffer[offset + SLAB_HEADER_LEN..offset + SLAB_HEADER_LEN + vlen as usize]
                .to_vec(),
            total,
        });
        offset = end;
    }
    Ok(slabs)
}

/// Derive the AES-CBC wrap key from `r1` and the 16-byte `anti_replay_seed`.
pub fn ckc_wrap_key(r1: &[u8], anti_replay_seed: &[u8]) -> Result<[u8; 16]> {
    if anti_replay_seed.len() != 16 {
        bail!(
            "anti-replay seed must be 16 bytes, got {}",
            anti_replay_seed.len()
        );
    }
    if r1.is_empty() {
        bail!("R1 is empty");
    }
    let digest = Sha1::digest(r1);
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    let mut seed = [0u8; 16];
    seed.copy_from_slice(anti_replay_seed);
    Ok(aes128_ecb_encrypt_block(&key, &seed))
}

/// Decrypt the CKC payload with the anti-replay wrap key, verify the R1 echo, and parse slabs.
pub fn decrypt_ckc_slabs(
    ckc: &CkcMessage,
    r1: &[u8],
    anti_replay_seed: &[u8],
) -> Result<Vec<Slab>> {
    let wrap_key = ckc_wrap_key(r1, anti_replay_seed)?;
    let plaintext = aes128_cbc_decrypt_nopad(&wrap_key, &ckc.iv, &ckc.payload)?;
    let slabs = parse_slabs(&plaintext)?;
    if let Some(r1_slab) = slabs.iter().find(|slab| slab.tag == TAG_R1) {
        if r1_slab.value.as_slice() != r1 {
            bail!("CKC R1 does not echo the SPC R1");
        }
    }
    Ok(slabs)
}

/// Decrypt the CKC and return its extended video-key block and metadata.
pub fn unwrap_ckc_extended(
    ckc: &CkcMessage,
    r1: &[u8],
    anti_replay_seed: &[u8],
) -> Result<(ExtendedCkPayload, CkcMetadata, Vec<Slab>)> {
    let slabs = decrypt_ckc_slabs(ckc, r1, anti_replay_seed)?;
    let meta = inspect_ckc_slabs(&slabs)?;
    let ext = meta.extended_ck.clone().ok_or_else(|| {
        crate::error::Error::new(format!(
            "CKC has no ExtendedCK (0x{TAG_EXTENDED_CK:016x}) block"
        ))
    })?;
    Ok((ext, meta, slabs))
}

/// Decrypt the CKC using SPC session material and extract the content key and IV (v1 EncryptedCK).
pub fn unwrap_ckc(
    ckc: &CkcMessage,
    r1: &[u8],
    anti_replay_seed: &[u8],
    sk: &[u8; 16],
) -> Result<CkcKey> {
    let slabs = decrypt_ckc_slabs(ckc, r1, anti_replay_seed)?;
    let encrypted_slab = slabs
        .iter()
        .find(|slab| slab.tag == TAG_ENCRYPTED_CK)
        .ok_or_else(|| {
            if slabs.iter().any(|slab| slab.tag == TAG_EXTENDED_CK) {
                let meta = inspect_ckc_slabs(&slabs).ok();
                match meta {
                    Some(meta) => {
                        let ext = meta.extended_ck.as_ref();
                        crate::error::Error::new(format!(
                            "CKC uses extended video key format (0x{TAG_EXTENDED_CK:016x}) instead of v1 EncryptedCK (hdcp_level={:?}, security_level_required={:?}, content_iv_hex={})",
                            meta.hdcp_level,
                            meta.security_level_required,
                            ext.map(|e| hex(&e.content_iv)).unwrap_or_default(),
                        ))
                    }
                    None => crate::error::Error::new(format!(
                        "CKC uses extended video key format (0x{TAG_EXTENDED_CK:016x}) instead of v1 EncryptedCK"
                    )),
                }
            } else {
                crate::error::Error::new("CKC has no EncryptedCK block")
            }
        })?;
    if encrypted_slab.value.len() != 32 {
        bail!(
            "EncryptedCK must hold a 16-byte IV and a 16-byte parcel, got {}",
            encrypted_slab.value.len()
        );
    }
    let mut content_iv = [0u8; 16];
    content_iv.copy_from_slice(&encrypted_slab.value[0..16]);
    let enc_block: [u8; 16] = encrypted_slab.value[16..32].try_into().expect("16 bytes");
    let content_key = aes128_ecb_decrypt_block(sk, &enc_block);
    Ok(CkcKey {
        key: content_key,
        iv: content_iv,
        r1: r1.to_vec(),
        slabs,
    })
}

fn hex(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
