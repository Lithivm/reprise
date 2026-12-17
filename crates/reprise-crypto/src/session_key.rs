//! D-function (DASk = D(R2)) and SessionKeyR1 builder/verifier.

use rand::RngCore;
use sha1::{Digest, Sha1};

use crate::aescrypto::{aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad, aes128_ecb_encrypt_block};
use crate::bail;
use crate::error::Result;

pub const R2_LEN: usize = 21;
pub const TAIL27: [u8; 27] = [
    0x80, 0xd3, 0x5c, 0xe9, 0x7a, 0x0f, 0xa8, 0x45, 0xe6, 0x8b, 0x34, 0xe1,
    0x92, 0x47, 0x00, 0xbd, 0x7e, 0x43, 0x0c, 0xd9, 0xaa, 0x7f, 0x58, 0x35,
    0x16, 0xfb, 0xe4,
];
pub const STAGE3_INIT: [u8; 16] = [
    0x05, 0x06, 0x89, 0x9e, 0xdf, 0xbe, 0x48, 0x1c, 0x97, 0x4f, 0x0a, 0xdd,
    0x1b, 0x18, 0x72, 0xa5,
];
pub const K3: [u8; 16] = [
    0x2c, 0x27, 0x2c, 0xab, 0x2d, 0x8c, 0x32, 0xfc, 0xac, 0xb3, 0xa4, 0xaa,
    0x37, 0x53, 0x45, 0x63,
];

#[rustfmt::skip]
pub const STAGE3_SBOX: [u8; 256] = [
    0xFD, 0x64, 0x21, 0x0E, 0xBA, 0x8C, 0xBF, 0xD7, 0xEE, 0x79, 0x86, 0x63, 0x16, 0x2B, 0xCD, 0x7A,
    0xF5, 0x25, 0xC0, 0x14, 0xA5, 0x80, 0x52, 0x0B, 0xDC, 0xD8, 0xB7, 0x13, 0x7E, 0xC1, 0x2F, 0x2A,
    0x56, 0x04, 0x1B, 0x4C, 0xF8, 0x54, 0x2E, 0xCE, 0x3B, 0xA8, 0xE8, 0xF1, 0x03, 0x6B, 0xED, 0xFE,
    0x58, 0x37, 0x87, 0xDA, 0x93, 0xB6, 0xC9, 0x50, 0x0F, 0xA1, 0x35, 0x60, 0x66, 0x72, 0x6A, 0xDF,
    0x32, 0x94, 0x42, 0xE3, 0x78, 0xE5, 0x5F, 0xB0, 0x19, 0xD9, 0xF0, 0x15, 0x17, 0xB1, 0xEA, 0xA9,
    0x71, 0x73, 0x0D, 0x77, 0x31, 0x92, 0xCC, 0x44, 0xE2, 0xF9, 0x7C, 0x05, 0x9E, 0x97, 0x9D, 0xC8,
    0xC3, 0x06, 0x5D, 0x43, 0x5C, 0x85, 0x6F, 0xBC, 0x3D, 0xF3, 0xD2, 0xAB, 0x09, 0x00, 0x5B, 0x51,
    0x1C, 0xB8, 0x5A, 0xE4, 0x83, 0x38, 0xC2, 0xD3, 0xA7, 0x26, 0x8E, 0x70, 0xC7, 0x18, 0xCB, 0xBD,
    0x74, 0x2D, 0xBE, 0x7F, 0xEF, 0x57, 0xD1, 0x99, 0xE6, 0x6D, 0xE9, 0xD0, 0x9B, 0x40, 0xA3, 0xDD,
    0xCF, 0x90, 0x69, 0xCA, 0x48, 0xD4, 0xA6, 0xB9, 0x11, 0x8F, 0xB4, 0xAC, 0x7B, 0xD5, 0x59, 0xB2,
    0x84, 0x55, 0x67, 0x65, 0x91, 0x1E, 0x3F, 0x82, 0x1F, 0x1D, 0x07, 0x9F, 0x45, 0x8D, 0x34, 0xEB,
    0xE7, 0xC6, 0x88, 0x68, 0x36, 0x75, 0x53, 0x46, 0xAE, 0x89, 0xF7, 0x02, 0xF4, 0x41, 0x33, 0x98,
    0xC5, 0x12, 0xA4, 0xA2, 0xAD, 0x0A, 0x4D, 0x10, 0xB5, 0xFB, 0x08, 0xE0, 0x01, 0x95, 0x22, 0x3C,
    0xAF, 0x3E, 0x96, 0x29, 0x23, 0xFF, 0x49, 0xF6, 0xBB, 0xFA, 0xEC, 0x24, 0x9A, 0x0C, 0xE1, 0x20,
    0x6C, 0x61, 0x28, 0x9C, 0x2C, 0x76, 0xFC, 0xD6, 0x4E, 0xC4, 0x8B, 0xF2, 0x4F, 0x47, 0xDB, 0x4B,
    0x27, 0x4A, 0xDE, 0x30, 0x8A, 0xAA, 0x6E, 0xB3, 0x5E, 0x3A, 0xA0, 0x81, 0x39, 0x62, 0x7D, 0x1A,
];

fn check_r2(r2: &[u8]) -> Result<()> {
    if r2.len() != R2_LEN {
        bail!("R2 must be 21 bytes, got {}", r2.len());
    }
    Ok(())
}

/// Stage 1: H16 = SHA-1(R2 || TAIL27)[:16].
pub fn stage1(r2: &[u8]) -> Result<[u8; 16]> {
    check_r2(r2)?;
    let mut hasher = Sha1::new();
    hasher.update(r2);
    hasher.update(TAIL27);
    let digest = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    Ok(out)
}

/// Stage 3: 47-round 16-lane S-box state machine over R2 || TAIL27, XORed with the final byte.
pub fn stage3(r2: &[u8]) -> Result<[u8; 16]> {
    check_r2(r2)?;
    let mut buf = [0u8; 48];
    buf[..21].copy_from_slice(r2);
    buf[21..].copy_from_slice(&TAIL27);
    let mut st = STAGE3_INIT;
    for &c in buf.iter().take(47) {
        for lane in st.iter_mut() {
            *lane = STAGE3_SBOX[(*lane ^ c) as usize];
        }
    }
    let last = buf[47];
    for lane in st.iter_mut() {
        *lane ^= last;
    }
    Ok(st)
}

/// Stage 5: AES-128-ECB-ENC(K3, H16).
pub fn stage5_aes3(h16: &[u8; 16]) -> [u8; 16] {
    aes128_ecb_encrypt_block(&K3, h16)
}

/// Compute the 16-byte DASk = D(R2).
pub fn dfunc(r2: &[u8]) -> Result<[u8; 16]> {
    let h16 = stage1(r2)?;
    let s3 = stage3(r2)?;
    let y = stage5_aes3(&h16);
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = y[i] ^ s3[i];
    }
    Ok(out)
}

/// Derive the 20-byte HU = SHA-1(serial_or_config_bytes).
///
/// `None` uses the default config `0123456789ABCDEF`.
pub fn derive_hu_from_config(config_hex: Option<&str>) -> [u8; 20] {
    let text = match config_hex {
        Some(raw) => {
            let cleaned = raw.trim().to_lowercase();
            let cleaned = cleaned.strip_prefix("0x").unwrap_or(&cleaned);
            cleaned.to_uppercase()
        }
        None => "0123456789ABCDEF".to_owned(),
    };
    Sha1::digest(text.as_bytes()).into()
}

/// Derive the 20-byte HU directly from raw serial bytes.
pub fn derive_hu_from_serial(serial: &[u8]) -> [u8; 20] {
    Sha1::digest(serial).into()
}

#[derive(Debug, Clone, Default)]
pub struct SessionKeyParts {
    pub sk: Option<[u8; 16]>,
    pub hu: Option<[u8; 20]>,
    pub r1: Option<[u8; 44]>,
    pub iv: Option<[u8; 16]>,
    pub integrity: Option<[u8; 16]>,
}

fn fill_array<const N: usize>(value: Option<[u8; N]>, rng: &mut impl RngCore) -> [u8; N] {
    value.unwrap_or_else(|| {
        let mut buf = [0u8; N];
        rng.fill_bytes(&mut buf);
        buf
    })
}

/// Build a valid 112-byte SessionKeyR1 and 16-byte SessionKeyR1Integrity.
///
/// Layout: IV(16) || AES-128-CBC(DASk, IV, SK(16) || HU(20) || R1(44) || Integrity(16)).
pub fn build_session_key_r1(
    r2: &[u8],
    parts: SessionKeyParts,
    rng: &mut impl RngCore,
) -> Result<([u8; 112], [u8; 16])> {
    check_r2(r2)?;
    let sk = fill_array(parts.sk, rng);
    let hu = fill_array(parts.hu, rng);
    let r1 = fill_array(parts.r1, rng);
    let iv = fill_array(parts.iv, rng);
    let integrity = fill_array(parts.integrity, rng);

    let dask = dfunc(r2)?;
    let mut plaintext = [0u8; 96];
    plaintext[0..16].copy_from_slice(&sk);
    plaintext[16..36].copy_from_slice(&hu);
    plaintext[36..80].copy_from_slice(&r1);
    plaintext[80..96].copy_from_slice(&integrity);
    let ciphertext = aes128_cbc_encrypt_nopad(&dask, &iv, &plaintext)?;
    let mut blob = [0u8; 112];
    blob[0..16].copy_from_slice(&iv);
    blob[16..112].copy_from_slice(&ciphertext);
    Ok((blob, integrity))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionKeyR1Verification {
    pub valid: bool,
    pub dask: [u8; 16],
    pub sk: [u8; 16],
    pub hu: [u8; 20],
    pub r1: [u8; 44],
    pub integrity_decrypted: [u8; 16],
}

/// Decrypt SessionKeyR1[16..112] with DASk = D(R2) and compare the trailing 16 bytes to `integrity`.
pub fn verify_session_key_r1(
    r2: &[u8],
    session_key_r1: &[u8],
    integrity: &[u8],
) -> Result<SessionKeyR1Verification> {
    if session_key_r1.len() != 112 {
        bail!("SessionKeyR1 must be 112 bytes, got {}", session_key_r1.len());
    }
    if integrity.len() != 16 {
        bail!("SessionKeyR1Integrity must be 16 bytes, got {}", integrity.len());
    }
    let dask = dfunc(r2)?;
    let pt = aes128_cbc_decrypt_nopad(&dask, &session_key_r1[..16], &session_key_r1[16..])?;
    let mut sk = [0u8; 16];
    let mut hu = [0u8; 20];
    let mut r1 = [0u8; 44];
    let mut dec_integrity = [0u8; 16];
    sk.copy_from_slice(&pt[0..16]);
    hu.copy_from_slice(&pt[16..36]);
    r1.copy_from_slice(&pt[36..80]);
    dec_integrity.copy_from_slice(&pt[80..96]);
    Ok(SessionKeyR1Verification {
        valid: dec_integrity.as_slice() == integrity,
        dask,
        sk,
        hu,
        r1,
        integrity_decrypted: dec_integrity,
    })
}
