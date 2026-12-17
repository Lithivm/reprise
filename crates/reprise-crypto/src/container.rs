//! SPC v2/v3 binary containers: header parsing, RSA-OAEP key wrapping, cert selection.

use std::collections::BTreeMap;

use rand::{CryptoRng, RngCore};
use rsa::pkcs1::DecodeRsaPublicKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::{Oaep, RsaPrivateKey, RsaPublicKey};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::aescrypto::{
    aes128_cbc_decrypt_nopad, aes128_cbc_encrypt_nopad, aes128_cmac,
};
use crate::bail;
use crate::error::{Error, Result};

pub const SPC_V2_VERSION: u32 = 2;
pub const SPC_V2_RESERVED: u32 = 0;
pub const SPC_V2_HEADER_LEN: usize = 304;

pub const SPC_V3_VERSION: u32 = 3;
pub const SPC_V3_RESERVED: u32 = 0;
pub const SPC_V3_HEADER_LEN: usize = 328;
pub const SPC_V3_INTEGRITY_TAG_LEN: usize = 16;
pub const SPC_V3_MIN_LEN: usize = SPC_V3_HEADER_LEN + SPC_V3_INTEGRITY_TAG_LEN;
pub const SPC_V3_WRAPPED_KEY_LEN: usize = 256;
pub const SPC_V3_CERT_HASH_LEN: usize = 32;
pub const SPC_V3_PROTOCOL_VERSION_UUID: [u8; 16] = [
    0x66, 0x44, 0xff, 0x2b, 0xa8, 0x7c, 0x99, 0xb6, 0xff, 0x96, 0x55, 0x27, 0x0c, 0xd0, 0x68, 0xa6,
];
pub const SPC_V3_ENCRYPTION_KEY_SEED: [u8; 16] = [
    0x70, 0xd1, 0xe6, 0xc3, 0x4f, 0x07, 0xe8, 0x49, 0xb3, 0xa6, 0x24, 0x34, 0x0f, 0x4f, 0x17, 0x6d,
];
pub const SPC_V3_INTEGRITY_KEY_SEED: [u8; 16] = [
    0x96, 0xd3, 0x43, 0x5f, 0x6e, 0xf0, 0x8d, 0x7d, 0x12, 0x1f, 0xa8, 0x6b, 0x25, 0x3e, 0x4a, 0xc9,
];
pub const SPC_V3_ENCRYPTION_IV_SEED: [u8; 16] = [
    0xc1, 0x1b, 0x3e, 0xd1, 0xa3, 0x80, 0x3f, 0x4e, 0x13, 0x22, 0xa0, 0x88, 0x03, 0x14, 0x5a, 0xc6,
];

pub const LEN_DATA_IV: usize = 16;
pub const LEN_SPCK: usize = 16;
pub const LEN_WRAPPED_KEY: usize = 256;
pub const LEN_CERT_HASH: usize = 20;

// ---------------------------------------------------------------------------
// Minimal DER helpers (certificate bundle splitting, SPKI extraction)
// ---------------------------------------------------------------------------

fn der_read_tlv(data: &[u8], off: usize) -> Result<(u8, &[u8], usize)> {
    if off + 2 > data.len() {
        bail!("DER truncated at offset {off}");
    }
    let tag = data[off];
    let len_byte = data[off + 1];
    let (len, hdr_end) = if len_byte & 0x80 == 0 {
        (len_byte as usize, off + 2)
    } else {
        let n = (len_byte & 0x7F) as usize;
        if n == 0 || n > 4 || off + 2 + n > data.len() {
            bail!("Invalid DER length at offset {off}");
        }
        let mut len = 0usize;
        for &b in &data[off + 2..off + 2 + n] {
            len = (len << 8) | b as usize;
        }
        (len, off + 2 + n)
    };
    let end = hdr_end
        .checked_add(len)
        .ok_or_else(|| Error::new(format!("DER length overflow at offset {off}")))?;
    if end > data.len() {
        bail!("DER value overruns buffer at offset {off}");
    }
    Ok((tag, &data[hdr_end..end], end))
}

/// Split concatenated DER certificates into `(offset, der_bytes)` entries.
pub fn split_der_certs(cert_bundle: &[u8]) -> Result<Vec<(usize, &[u8])>> {
    if cert_bundle.is_empty() {
        bail!("Empty certificate buffer");
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < cert_bundle.len() {
        if off + 2 > cert_bundle.len() || cert_bundle[off] != 0x30 {
            bail!("Expected ASN.1 SEQUENCE (0x30) at offset {off}");
        }
        let (_, _, next) = der_read_tlv(cert_bundle, off)?;
        out.push((off, &cert_bundle[off..next]));
        off = next;
    }
    Ok(out)
}

fn integer_bits(value: &[u8]) -> usize {
    let trimmed: Vec<u8> = value.iter().copied().skip_while(|&b| b == 0).collect();
    match trimmed.first() {
        Some(&first) => (trimmed.len() - 1) * 8 + (8 - first.leading_zeros() as usize),
        None => 0,
    }
}

/// Extract an RSA public key and its modulus size in bits from a DER certificate.
fn cert_rsa_public_key(cert_der: &[u8]) -> Result<Option<(usize, RsaPublicKey)>> {
    let (tag, cert_body, _) = der_read_tlv(cert_der, 0)?;
    if tag != 0x30 {
        bail!("certificate is not a SEQUENCE");
    }
    let (tag, tbs, _) = der_read_tlv(cert_body, 0)?;
    if tag != 0x30 {
        bail!("tbsCertificate is not a SEQUENCE");
    }
    let mut off = 0usize;
    let (tag, _, next) = der_read_tlv(tbs, off)?;
    if tag == 0xA0 {
        off = next;
    }
    for _ in 0..5 {
        let (_, _, next) = der_read_tlv(tbs, off)?;
        off = next;
    }
    let (tag, spki, _) = der_read_tlv(tbs, off)?;
    if tag != 0x30 {
        bail!("subjectPublicKeyInfo is not a SEQUENCE");
    }
    let (tag, alg, alg_next) = der_read_tlv(spki, 0)?;
    if tag != 0x30 {
        bail!("AlgorithmIdentifier is not a SEQUENCE");
    }
    let (tag, oid, _) = der_read_tlv(alg, 0)?;
    if tag != 0x06 {
        bail!("AlgorithmIdentifier has no OID");
    }
    const RSA_ENCRYPTION_OID: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    if oid != RSA_ENCRYPTION_OID {
        return Ok(None);
    }
    let (tag, bit_string, _) = der_read_tlv(spki, alg_next)?;
    if tag != 0x03 || bit_string.is_empty() || bit_string[0] != 0 {
        return Ok(None);
    }
    let pkcs1_der = &bit_string[1..];
    let (tag, rsa_body, _) = der_read_tlv(pkcs1_der, 0)?;
    if tag != 0x30 {
        bail!("RSAPublicKey is not a SEQUENCE");
    }
    let (tag, modulus, _) = der_read_tlv(rsa_body, 0)?;
    if tag != 0x02 {
        bail!("RSAPublicKey modulus is not an INTEGER");
    }
    let key_size = integer_bits(modulus);
    let public_key = RsaPublicKey::from_pkcs1_der(pkcs1_der)
        .map_err(|e| Error::new(format!("invalid RSA public key: {e}")))?;
    Ok(Some((key_size, public_key)))
}

#[derive(Debug, Clone)]
pub struct LeafCert {
    pub index: usize,
    pub offset: usize,
    pub der: Vec<u8>,
    pub sha1: [u8; 20],
    pub key_size: usize,
    pub public_key: RsaPublicKey,
}

fn collect_rsa_leaves(cert_bundle: &[u8]) -> Result<Vec<LeafCert>> {
    let entries = split_der_certs(cert_bundle)?;
    let mut leaves = Vec::new();
    for (index, (offset, der)) in entries.into_iter().enumerate() {
        if let Some((key_size, public_key)) = cert_rsa_public_key(der)? {
            let sha1: [u8; 20] = Sha1::digest(der).into();
            leaves.push(LeafCert {
                index,
                offset,
                der: der.to_vec(),
                sha1,
                key_size,
                public_key,
            });
        }
    }
    Ok(leaves)
}

/// Select the last RSA-2048 certificate from a DER cert or concatenated DER bundle.
pub fn select_leaf_cert(cert_bundle: &[u8]) -> Result<LeafCert> {
    let leaves = collect_rsa_leaves(cert_bundle)?;
    let rsa2048: Vec<LeafCert> = leaves.into_iter().filter(|l| l.key_size == 2048).collect();
    rsa2048
        .into_iter()
        .last()
        .ok_or_else(|| Error::new("No RSA-2048 leaf certificate found in bundle"))
}

fn select_first_rsa2048(cert_bundle: &[u8]) -> Result<LeafCert> {
    let leaves = collect_rsa_leaves(cert_bundle)?;
    leaves
        .into_iter()
        .find(|l| l.key_size == 2048)
        .ok_or_else(|| Error::new("SPC v3 requires a 2048-bit RSA leaf certificate"))
}

/// Return the 20-byte SHA-1 hash of the selected RSA-2048 leaf certificate.
pub fn cert_sha1(cert_der: &[u8]) -> Result<[u8; 20]> {
    Ok(select_leaf_cert(cert_der)?.sha1)
}

/// Parse a PKCS#8 DER RSA private key.
pub fn private_key_from_pkcs8_der(der: &[u8]) -> Result<RsaPrivateKey> {
    RsaPrivateKey::from_pkcs8_der(der)
        .map_err(|e| Error::new(format!("invalid PKCS#8 RSA private key: {e}")))
}

// ---------------------------------------------------------------------------
// RSA-OAEP-SHA256
// ---------------------------------------------------------------------------

pub fn rsa_oaep_sha256_encrypt(
    public_key: &RsaPublicKey,
    plaintext: &[u8],
    rng: &mut (impl RngCore + CryptoRng),
) -> Result<Vec<u8>> {
    if public_key.n().bits() != 2048 {
        bail!("RSA-2048 public key is required, got {}-bit", public_key.n().bits());
    }
    let wrapped = public_key
        .encrypt(rng, Oaep::new::<Sha256>(), plaintext)
        .map_err(|e| Error::new(format!("RSA-OAEP encrypt failed: {e}")))?;
    if wrapped.len() != LEN_WRAPPED_KEY {
        bail!("Unexpected wrapped key length {} != 256", wrapped.len());
    }
    Ok(wrapped)
}

pub fn rsa_oaep_sha256_decrypt(
    private_key: &RsaPrivateKey,
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    if ciphertext.len() != LEN_WRAPPED_KEY {
        bail!("Expected 256-byte wrapped key, got {}", ciphertext.len());
    }
    private_key
        .decrypt(Oaep::new::<Sha256>(), ciphertext)
        .map_err(|e| Error::new(format!("RSA-OAEP decrypt failed: {e}")))
}

// ---------------------------------------------------------------------------
// SPC v2
// ---------------------------------------------------------------------------

fn u32_be(data: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(data[off..off + 4].try_into().expect("4 bytes"))
}

/// Assemble a complete SPC v2 binary message from plaintext TLLV bytes.
pub fn build_spc(
    tllv_bytes: &[u8],
    cert_der: &[u8],
    spck: Option<[u8; 16]>,
    data_iv: Option<[u8; 16]>,
    rng: &mut (impl RngCore + CryptoRng),
) -> Result<Vec<u8>> {
    if tllv_bytes.is_empty() || tllv_bytes.len() % 16 != 0 {
        bail!(
            "tllv_bytes length must be a positive multiple of 16, got {}",
            tllv_bytes.len()
        );
    }
    let key = spck.unwrap_or_else(|| random_block(rng));
    let iv = data_iv.unwrap_or_else(|| random_block(rng));

    let leaf = select_leaf_cert(cert_der)?;
    let wrapped_key = rsa_oaep_sha256_encrypt(&leaf.public_key, &key, rng)?;
    let payload = aes128_cbc_encrypt_nopad(&key, &iv, tllv_bytes)?;

    let mut out = Vec::with_capacity(SPC_V2_HEADER_LEN + payload.len());
    out.extend_from_slice(&SPC_V2_VERSION.to_be_bytes());
    out.extend_from_slice(&SPC_V2_RESERVED.to_be_bytes());
    out.extend_from_slice(&iv);
    out.extend_from_slice(&wrapped_key);
    out.extend_from_slice(&leaf.sha1);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

fn random_block(rng: &mut (impl RngCore + CryptoRng)) -> [u8; 16] {
    let mut buf = [0u8; 16];
    rng.fill_bytes(&mut buf);
    buf
}

#[derive(Debug, Default, Clone)]
pub struct ParseSpcOptions<'a> {
    pub expected_cert_der: Option<&'a [u8]>,
    pub expected_cert_hash: Option<[u8; 20]>,
    pub spck: Option<[u8; 16]>,
    pub private_key: Option<&'a RsaPrivateKey>,
}

#[derive(Debug, Clone)]
pub struct ParsedSpc {
    pub total_len: usize,
    pub version: u32,
    pub reserved: u32,
    pub data_iv: [u8; 16],
    pub wrapped_key: Vec<u8>,
    pub cert_hash: [u8; 20],
    pub payload_len: u32,
    pub payload: Vec<u8>,
    pub unwrapped_spck: Option<Vec<u8>>,
    pub plaintext_tllv: Option<Vec<u8>>,
    pub checks: BTreeMap<&'static str, bool>,
    pub valid: bool,
}

fn build_spc_v2_checks(
    version: u32,
    reserved: u32,
    wrapped_key_len: usize,
    cert_hash_len: usize,
    payload_len: u32,
    total_len: usize,
) -> BTreeMap<&'static str, bool> {
    let mut checks = BTreeMap::new();
    checks.insert("version_eq_2", version == SPC_V2_VERSION);
    checks.insert("reserved_eq_0", reserved == SPC_V2_RESERVED);
    checks.insert("wrapped_len_256", wrapped_key_len == LEN_WRAPPED_KEY);
    checks.insert("cert_hash_len_20", cert_hash_len == LEN_CERT_HASH);
    checks.insert("payload_non_empty", payload_len > 0);
    checks.insert("payload_len_mod16", payload_len % 16 == 0);
    checks.insert("size_conservation", SPC_V2_HEADER_LEN + payload_len as usize == total_len);
    checks
}

/// Parse an SPC v2 binary message and validate structural invariants.
pub fn parse_spc(data: &[u8], opts: ParseSpcOptions<'_>) -> Result<ParsedSpc> {
    let total_len = data.len();
    if total_len < SPC_V2_HEADER_LEN {
        bail!("SPC buffer too short: {total_len} < {SPC_V2_HEADER_LEN}");
    }
    let version = u32_be(data, 0);
    let reserved = u32_be(data, 4);
    let data_iv: [u8; 16] = data[8..24].try_into().expect("16 bytes");
    let wrapped_key = &data[24..280];
    let cert_hash: [u8; 20] = data[280..300].try_into().expect("20 bytes");
    let payload_len = u32_be(data, 300);
    let payload = &data[304..];

    let mut checks = build_spc_v2_checks(
        version,
        reserved,
        wrapped_key.len(),
        cert_hash.len(),
        payload_len,
        total_len,
    );

    let exp_hash = match (opts.expected_cert_hash, opts.expected_cert_der) {
        (Some(hash), _) => Some(hash),
        (None, Some(der)) => Some(select_leaf_cert(der)?.sha1),
        (None, None) => None,
    };
    if let Some(hash) = exp_hash {
        checks.insert("cert_hash_match", cert_hash == hash);
    }

    let mut unwrapped_spck: Option<Vec<u8>> = None;
    if let Some(private_key) = opts.private_key {
        let unwrapped = rsa_oaep_sha256_decrypt(private_key, wrapped_key)?;
        checks.insert("oaep_unwrap_len_16", unwrapped.len() == 16);
        if let Some(spck) = opts.spck {
            checks.insert("oaep_spck_match", unwrapped.as_slice() == spck.as_slice());
        }
        unwrapped_spck = Some(unwrapped);
    }

    let decrypt_key: Option<Vec<u8>> = match (&unwrapped_spck, opts.spck) {
        (Some(unwrapped), _) => Some(unwrapped.clone()),
        (None, Some(spck)) => Some(spck.to_vec()),
        (None, None) => None,
    };

    let payload_non_empty = payload_len > 0;
    let payload_aligned = payload_len % 16 == 0;
    let size_ok = SPC_V2_HEADER_LEN + payload_len as usize == total_len;

    let mut plaintext_tllv = None;
    if let Some(key) = decrypt_key {
        if size_ok && payload_aligned && payload_non_empty {
            plaintext_tllv = Some(aes128_cbc_decrypt_nopad(&key, &data_iv, payload)?);
        }
    }

    let valid = checks.values().all(|&v| v);
    Ok(ParsedSpc {
        total_len,
        version,
        reserved,
        data_iv,
        wrapped_key: wrapped_key.to_vec(),
        cert_hash,
        payload_len,
        payload: payload.to_vec(),
        unwrapped_spck,
        plaintext_tllv,
        checks,
        valid,
    })
}

// ---------------------------------------------------------------------------
// SPC v3
// ---------------------------------------------------------------------------

/// Derive `(encryption_key, encryption_iv, integrity_key)` from a 16-byte SPC v3 master key.
pub fn derive_spc_v3_keys(master_key: &[u8; 16]) -> ([u8; 16], [u8; 16], [u8; 16]) {
    (
        crate::aescrypto::aes128_ecb_encrypt_block(master_key, &SPC_V3_ENCRYPTION_KEY_SEED),
        crate::aescrypto::aes128_ecb_encrypt_block(master_key, &SPC_V3_ENCRYPTION_IV_SEED),
        crate::aescrypto::aes128_ecb_encrypt_block(master_key, &SPC_V3_INTEGRITY_KEY_SEED),
    )
}

/// Compute the 16-byte AES-128-CMAC transport integrity tag for an SPC v3 message.
pub fn compute_spc_v3_cmac(integrity_key: &[u8; 16], data: &[u8]) -> [u8; 16] {
    aes128_cmac(integrity_key, data)
}

/// Wrap a 16-byte-aligned TLLV stream into an SPC v3 container.
///
/// Returns `(spc_bytes, master_key, data_iv)`.
pub fn build_spc_v3_container(
    plaintext_tllv: &[u8],
    cert_der: &[u8],
    master_key: Option<[u8; 16]>,
    protocol_version_uuid: Option<[u8; 16]>,
    rng: &mut (impl RngCore + CryptoRng),
) -> Result<(Vec<u8>, [u8; 16], [u8; 16])> {
    if plaintext_tllv.is_empty() || plaintext_tllv.len() % 16 != 0 {
        bail!(
            "SPC v3 plaintext TLLV payload must be non-empty and 16-byte aligned, got {}",
            plaintext_tllv.len()
        );
    }
    let uuid = protocol_version_uuid.unwrap_or(SPC_V3_PROTOCOL_VERSION_UUID);
    let mk = master_key.unwrap_or_else(|| random_block(rng));
    let leaf = select_first_rsa2048(cert_der)?;
    let wrapped_key = rsa_oaep_sha256_encrypt(&leaf.public_key, &mk, rng)?;
    let cert_hash_256: [u8; 32] = Sha256::digest(&leaf.der).into();
    let (enc_key, enc_iv, int_key) = derive_spc_v3_keys(&mk);
    let enc_payload = aes128_cbc_encrypt_nopad(&enc_key, &enc_iv, plaintext_tllv)?;

    let mut cmac_input = Vec::with_capacity(256 + 32 + 16 + enc_payload.len());
    cmac_input.extend_from_slice(&wrapped_key);
    cmac_input.extend_from_slice(&cert_hash_256);
    cmac_input.extend_from_slice(&[0u8; 12]);
    cmac_input.extend_from_slice(&(enc_payload.len() as u32).to_be_bytes());
    cmac_input.extend_from_slice(&enc_payload);
    let integrity_tag = compute_spc_v3_cmac(&int_key, &cmac_input);

    let mut out = Vec::with_capacity(SPC_V3_HEADER_LEN + enc_payload.len() + 16);
    out.extend_from_slice(&SPC_V3_VERSION.to_be_bytes());
    out.extend_from_slice(&SPC_V3_RESERVED.to_be_bytes());
    out.extend_from_slice(&uuid);
    out.extend_from_slice(&cmac_input);
    out.extend_from_slice(&integrity_tag);
    Ok((out, mk, enc_iv))
}

#[derive(Debug, Clone)]
pub struct ParsedSpcV3 {
    pub valid: bool,
    pub version: u32,
    pub reserved: u32,
    pub protocol_version_uuid: [u8; 16],
    pub wrapped_key: Vec<u8>,
    pub cert_hash_256: [u8; 32],
    pub payload_length: u32,
    pub integrity_tag: Vec<u8>,
    pub master_key: Option<[u8; 16]>,
    pub encryption_key: Option<[u8; 16]>,
    pub data_iv: Option<[u8; 16]>,
    pub integrity_key: Option<[u8; 16]>,
    pub plaintext_tllv: Option<Vec<u8>>,
    pub checks: BTreeMap<&'static str, bool>,
}

/// Parse and validate an SPC v3 binary container.
pub fn parse_spc_v3_container(
    spc_bytes: &[u8],
    expected_cert_der: Option<&[u8]>,
    master_key: Option<[u8; 16]>,
    private_key: Option<&RsaPrivateKey>,
) -> Result<ParsedSpcV3> {
    let raw = spc_bytes;
    if raw.len() < SPC_V3_MIN_LEN {
        bail!("SPC v3 buffer too short: {} < {SPC_V3_MIN_LEN}", raw.len());
    }
    let mut checks = BTreeMap::new();
    let version = u32_be(raw, 0);
    let reserved = u32_be(raw, 4);
    let protocol_version_uuid: [u8; 16] = raw[8..24].try_into().expect("16 bytes");
    let wrapped_key = raw[24..280].to_vec();
    let cert_hash_256: [u8; 32] = raw[280..312].try_into().expect("32 bytes");
    let reserved_pad = &raw[312..324];
    let payload_length = u32_be(raw, 324);
    let expected_total = SPC_V3_HEADER_LEN + payload_length as usize + SPC_V3_INTEGRITY_TAG_LEN;

    checks.insert("min_length", true);
    checks.insert("version_is_3", version == SPC_V3_VERSION);
    checks.insert("reserved_zero", reserved == SPC_V3_RESERVED);
    checks.insert(
        "protocol_version_uuid",
        protocol_version_uuid == SPC_V3_PROTOCOL_VERSION_UUID,
    );
    checks.insert("reserved_pad_zero", reserved_pad.iter().all(|&b| b == 0));
    checks.insert(
        "payload_aligned_16",
        payload_length > 0 && payload_length % 16 == 0,
    );
    let length_matches = raw.len() == expected_total;
    checks.insert("length_matches", length_matches);

    if let Some(expected_cert_der) = expected_cert_der {
        let leaf = select_first_rsa2048(expected_cert_der)?;
        let digest: [u8; 32] = Sha256::digest(&leaf.der).into();
        checks.insert("cert_hash_matches", cert_hash_256 == digest);
    }

    let (enc_payload, integrity_tag): (&[u8], &[u8]) = if length_matches {
        (
            &raw[SPC_V3_HEADER_LEN..SPC_V3_HEADER_LEN + payload_length as usize],
            &raw[SPC_V3_HEADER_LEN + payload_length as usize..],
        )
    } else {
        (&[], &[])
    };

    let mk_resolved: Option<[u8; 16]> = if let Some(mk) = master_key {
        Some(mk)
    } else if let Some(private_key) = private_key.filter(|_| length_matches) {
        match rsa_oaep_sha256_decrypt(private_key, &wrapped_key) {
            Ok(decrypted) if decrypted.len() >= 16 => {
                checks.insert("rsa_decrypt_ok", true);
                let mut mk = [0u8; 16];
                mk.copy_from_slice(&decrypted[..16]);
                Some(mk)
            }
            _ => {
                checks.insert("rsa_decrypt_ok", false);
                None
            }
        }
    } else {
        None
    };

    let mut parsed = ParsedSpcV3 {
        valid: false,
        version,
        reserved,
        protocol_version_uuid,
        wrapped_key,
        cert_hash_256,
        payload_length,
        integrity_tag: integrity_tag.to_vec(),
        master_key: mk_resolved,
        encryption_key: None,
        data_iv: None,
        integrity_key: None,
        plaintext_tllv: None,
        checks: BTreeMap::new(),
    };

    let payload_aligned = payload_length > 0 && payload_length % 16 == 0;
    if let Some(mk) = mk_resolved {
        if length_matches && payload_aligned {
            let (enc_key, enc_iv, int_key) = derive_spc_v3_keys(&mk);
            let calc_cmac = compute_spc_v3_cmac(
                &int_key,
                &raw[24..SPC_V3_HEADER_LEN + payload_length as usize],
            );
            let cmac_valid = calc_cmac.as_slice() == integrity_tag;
            checks.insert("cmac_valid", cmac_valid);
            parsed.encryption_key = Some(enc_key);
            parsed.data_iv = Some(enc_iv);
            parsed.integrity_key = Some(int_key);
            if cmac_valid {
                parsed.plaintext_tllv = Some(aes128_cbc_decrypt_nopad(
                    &enc_key, &enc_iv, enc_payload,
                )?);
            }
        }
    }

    parsed.valid = checks.values().all(|&v| v);
    parsed.checks = checks;
    Ok(parsed)
}
