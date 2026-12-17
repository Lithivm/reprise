//! ExtDeviceAuthBlock (88 B) and compact macOS DeviceIdentity (36 B) codecs
//! (Kotone `device_auth.py` port, MIT).

use rand::RngCore;
use sha1::{Digest, Sha1};

use crate::aescrypto::{aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad};
use crate::bail;
use crate::container;
use crate::error::Result;
use crate::fields::{IV_EXT, K_EXT};

pub const EXT_DEVICE_AUTH_VERSION: u32 = 2;
pub const EXT_DEVICE_AUTH_BODY_LEN: usize = 80;
pub const EXT_DEVICE_AUTH_TOTAL_LEN: usize = 88;
pub const EXT_DEVICE_AUTH_NONCE_LEN: usize = 16;
pub const EXT_DEVICE_AUTH_CERT_SHA1_LEN: usize = 20;
pub const EXT_DEVICE_AUTH_SESSION_MATERIAL_LEN: usize = 32;
pub const EXT_DEVICE_AUTH_FLAGS: u32 = 0x1408_0100;
pub const EXT_DEVICE_AUTH_TYPE: u32 = 4;
pub const EXT_DEVICE_AUTH_TYPE_MACOS: u32 = 2;
pub const EXT_DEVICE_AUTH_AES_KEY: [u8; 16] = K_EXT;
pub const EXT_DEVICE_AUTH_AES_IV: [u8; 16] = IV_EXT;

pub const MACOS_DEVICE_IDENTITY_LEN: usize = 36;

fn require_len(value: &[u8], size: usize, name: &str) -> Result<()> {
    if value.len() != size {
        bail!("{name} must be {size} bytes, got {}", value.len());
    }
    Ok(())
}

fn resolve_ext_device_auth_cert_sha1(
    cert_sha1: Option<&[u8]>,
    cert_der: Option<&[u8]>,
) -> Result<[u8; 20]> {
    if let Some(v) = cert_sha1 {
        require_len(v, EXT_DEVICE_AUTH_CERT_SHA1_LEN, "cert_sha1")?;
        let mut out = [0u8; 20];
        out.copy_from_slice(v);
        return Ok(out);
    }
    let raw = match cert_der {
        Some(v) => v,
        None => bail!("either cert_sha1 or cert_der is required for ExtDeviceAuthBlock"),
    };
    if raw.is_empty() {
        bail!("cert_der must not be empty");
    }
    if let Ok(sha1) = container::cert_sha1(raw) {
        return Ok(sha1);
    }
    let certs = container::split_der_certs(raw)?;
    match certs.first() {
        Some((_, der)) => Ok(Sha1::digest(der).into()),
        None => bail!("cert_der contains no certificates"),
    }
}

/// Encode an ExtDeviceAuthBlock 8-byte header (version, body_len) + body.
pub fn encode_ext_device_auth_value(body: &[u8], version: u32) -> Result<Vec<u8>> {
    if body.is_empty() {
        bail!("ext_device_auth body must not be empty");
    }
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

/// Assemble the 80-byte plaintext body: nonce16 | flags | auth_type | cert_sha1 | len32 | material32.
pub fn encode_ext_device_auth_plaintext(
    cert_sha1: Option<&[u8]>,
    cert_der: Option<&[u8]>,
    nonce: Option<&[u8]>,
    session_material: Option<&[u8]>,
    flags: u32,
    auth_type: u32,
    rng: &mut impl RngCore,
) -> Result<Vec<u8>> {
    let nonce_bytes: Vec<u8> = match nonce {
        Some(v) => {
            require_len(v, EXT_DEVICE_AUTH_NONCE_LEN, "nonce")?;
            v.to_vec()
        }
        None => {
            let mut b = vec![0u8; EXT_DEVICE_AUTH_NONCE_LEN];
            rng.fill_bytes(&mut b);
            b
        }
    };
    let cert_digest = resolve_ext_device_auth_cert_sha1(cert_sha1, cert_der)?;
    let material_bytes: Vec<u8> = match session_material {
        Some(v) => {
            require_len(v, EXT_DEVICE_AUTH_SESSION_MATERIAL_LEN, "session_material")?;
            v.to_vec()
        }
        None => {
            let mut b = vec![0u8; EXT_DEVICE_AUTH_SESSION_MATERIAL_LEN];
            rng.fill_bytes(&mut b);
            b
        }
    };
    let mut out = Vec::with_capacity(EXT_DEVICE_AUTH_BODY_LEN);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&auth_type.to_be_bytes());
    out.extend_from_slice(&cert_digest);
    out.extend_from_slice(&(material_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&material_bytes);
    Ok(out)
}

/// Encode an 88-byte ExtDeviceAuthBlock (8-byte header + AES-128-CBC encrypted 80-byte body).
pub fn encode_ext_device_auth_block(
    cert_sha1: Option<&[u8]>,
    cert_der: Option<&[u8]>,
    nonce: Option<&[u8]>,
    session_material: Option<&[u8]>,
    plaintext_body: Option<&[u8]>,
    flags: u32,
    auth_type: u32,
    version: u32,
    rng: &mut impl RngCore,
) -> Result<Vec<u8>> {
    let body_plain: Vec<u8> = match plaintext_body {
        Some(v) => {
            require_len(v, EXT_DEVICE_AUTH_BODY_LEN, "plaintext_body")?;
            v.to_vec()
        }
        None => encode_ext_device_auth_plaintext(
            cert_sha1,
            cert_der,
            nonce,
            session_material,
            flags,
            auth_type,
            rng,
        )?,
    };
    let encrypted_body = aes128_cbc_encrypt_nopad(&EXT_DEVICE_AUTH_AES_KEY, &EXT_DEVICE_AUTH_AES_IV, &body_plain)?;
    encode_ext_device_auth_value(&encrypted_body, version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedExtDeviceAuth {
    pub version: u32,
    pub body_len: u32,
    pub nonce: [u8; 16],
    pub flags: u32,
    pub auth_type: u32,
    pub cert_sha1: [u8; 20],
    pub session_material_len: u32,
    pub session_material: [u8; 32],
    pub plaintext_body: Vec<u8>,
}

/// Decode and decrypt an 88-byte ExtDeviceAuthBlock into its structured fields.
pub fn decode_ext_device_auth_block(raw: &[u8]) -> Result<DecodedExtDeviceAuth> {
    if raw.len() != EXT_DEVICE_AUTH_TOTAL_LEN {
        bail!(
            "ExtDeviceAuthBlock must be 88 bytes, got {}",
            raw.len()
        );
    }
    let version = u32::from_be_bytes(raw[0..4].try_into().expect("4 bytes"));
    let body_len = u32::from_be_bytes(raw[4..8].try_into().expect("4 bytes"));
    if body_len as usize != EXT_DEVICE_AUTH_BODY_LEN {
        bail!(
            "ExtDeviceAuthBlock body length must be 80 bytes, got {body_len}"
        );
    }
    let body_plain = aes128_cbc_decrypt_nopad(&EXT_DEVICE_AUTH_AES_KEY, &EXT_DEVICE_AUTH_AES_IV, &raw[8..])?;
    let mut nonce = [0u8; 16];
    let mut cert_sha1 = [0u8; 20];
    let mut session_material = [0u8; 32];
    nonce.copy_from_slice(&body_plain[0..16]);
    let flags = u32::from_be_bytes(body_plain[16..20].try_into().expect("4 bytes"));
    let auth_type = u32::from_be_bytes(body_plain[20..24].try_into().expect("4 bytes"));
    cert_sha1.copy_from_slice(&body_plain[24..44]);
    let session_material_len = u32::from_be_bytes(body_plain[44..48].try_into().expect("4 bytes"));
    session_material.copy_from_slice(&body_plain[48..80]);
    Ok(DecodedExtDeviceAuth {
        version,
        body_len,
        nonce,
        flags,
        auth_type,
        cert_sha1,
        session_material_len,
        session_material,
        plaintext_body: body_plain,
    })
}

/// Encode the 36-byte compact macOS DeviceIdentity value:
/// version(4) | flags(4) | platform_uuid(16) | reserved0(4) | reserved1(4) | os_version(4).
pub fn encode_macos_device_identity_value(
    platform_uuid: &[u8],
    version: u32,
    flags: u32,
    os_version: u32,
) -> Result<[u8; MACOS_DEVICE_IDENTITY_LEN]> {
    require_len(platform_uuid, 16, "platform_uuid")?;
    let mut out = [0u8; MACOS_DEVICE_IDENTITY_LEN];
    out[0..4].copy_from_slice(&version.to_be_bytes());
    out[4..8].copy_from_slice(&flags.to_be_bytes());
    out[8..24].copy_from_slice(platform_uuid);
    out[24..28].copy_from_slice(&0u32.to_be_bytes());
    out[28..32].copy_from_slice(&0u32.to_be_bytes());
    out[32..36].copy_from_slice(&os_version.to_be_bytes());
    Ok(out)
}

/// Parse a canonical UUID string (8-4-4-4-12 hex) into 16 bytes.
pub fn parse_uuid_string(text: &str) -> Result<[u8; 16]> {
    let trimmed = text.trim();
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        bail!("io_platform_uuid must be a valid UUID string");
    }
    let hex: String = parts.concat();
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        match u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16) {
            Ok(b) => *byte = b,
            Err(_) => bail!("io_platform_uuid must be a valid UUID string"),
        }
    }
    Ok(out)
}

/// Format 16 UUID bytes as canonical uppercase UUID string.
pub fn format_uuid_string(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Parse an IOPlatformUUID string and encode the 36-byte macOS DeviceIdentity.
pub fn encode_macos_device_identity_from_uuid(
    io_platform_uuid: &str,
    version: u32,
    flags: u32,
    os_version: u32,
) -> Result<[u8; MACOS_DEVICE_IDENTITY_LEN]> {
    let bytes = parse_uuid_string(io_platform_uuid)?;
    encode_macos_device_identity_value(&bytes, version, flags, os_version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedMacosDeviceIdentity {
    pub version: u32,
    pub flags: u32,
    pub platform_uuid: [u8; 16],
    pub platform_uuid_str: String,
    pub reserved: (u32, u32),
    pub os_version: u32,
}

/// Decode a 36-byte compact macOS DeviceIdentity value.
pub fn decode_macos_device_identity_value(raw: &[u8]) -> Result<DecodedMacosDeviceIdentity> {
    require_len(raw, MACOS_DEVICE_IDENTITY_LEN, "device_identity")?;
    let version = u32::from_be_bytes(raw[0..4].try_into().expect("4 bytes"));
    let flags = u32::from_be_bytes(raw[4..8].try_into().expect("4 bytes"));
    let mut platform_uuid = [0u8; 16];
    platform_uuid.copy_from_slice(&raw[8..24]);
    let reserved0 = u32::from_be_bytes(raw[24..28].try_into().expect("4 bytes"));
    let reserved1 = u32::from_be_bytes(raw[28..32].try_into().expect("4 bytes"));
    let os_version = u32::from_be_bytes(raw[32..36].try_into().expect("4 bytes"));
    Ok(DecodedMacosDeviceIdentity {
        version,
        flags,
        platform_uuid,
        platform_uuid_str: format_uuid_string(&platform_uuid),
        reserved: (reserved0, reserved1),
        os_version,
    })
}
