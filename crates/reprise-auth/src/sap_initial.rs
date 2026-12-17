//! SAP initial setup packet construction: RSA-OAEP, payload encryption, and framing.
//!
//! Rust port of hiro/auth/sap_initial.py (AGPL-3.0, reimplemented).

use num_bigint::BigUint;
use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::adi_core::aes_block_encrypt;
use crate::backend::expand_aes128_key;

pub const PACKET_LEN: usize = 354;

/// Encrypt the 48-byte initial payload under the transport key (AES-CBC).
pub fn encrypt_initial_payload(
    loader_key: &[u8],
    payload_nonce: &[u8],
    padding: &[u8],
    transport_key: &[u8],
    iv: &[u8],
    device_type: u32,
) -> Result<Vec<u8>> {
    if loader_key.len() != 16 {
        return Err(Error::new("loader key must be 16 bytes"));
    }
    if payload_nonce.len() != 16 {
        return Err(Error::new("payload nonce must be 16 bytes"));
    }
    if padding.len() != 11 {
        return Err(Error::new("payload padding must be 11 bytes"));
    }
    if transport_key.len() != 16 {
        return Err(Error::new("transport key must be 16 bytes"));
    }
    if iv.len() != 16 {
        return Err(Error::new("payload IV must be 16 bytes"));
    }
    let mut plaintext = [0u8; 48];
    plaintext[0] = 2;
    plaintext[1..5].copy_from_slice(&device_type.to_be_bytes());
    plaintext[5..21].copy_from_slice(loader_key);
    plaintext[21..37].copy_from_slice(payload_nonce);
    plaintext[37..48].copy_from_slice(padding);
    expand_aes128_key(transport_key)?;
    let mut previous = [0u8; 16];
    previous.copy_from_slice(iv);
    let mut ciphertext = Vec::with_capacity(48);
    for block in plaintext.chunks_exact(16) {
        let mut xored = [0u8; 16];
        for index in 0..16 {
            xored[index] = block[index] ^ previous[index];
        }
        previous = aes_block_encrypt(transport_key, &xored)?;
        ciphertext.extend_from_slice(&previous);
    }
    Ok(ciphertext)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    Sha1::digest(data).into()
}

/// MGF1 mask generation built on SHA-1.
pub fn mgf1_sha1(seed: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    let mut counter = 0u32;
    let mut input = Vec::with_capacity(seed.len() + 4);
    input.extend_from_slice(seed);
    input.extend_from_slice(&[0u8; 4]);
    while out.len() < length {
        input[seed.len()..].copy_from_slice(&counter.to_be_bytes());
        out.extend_from_slice(&sha1(&input));
        counter = counter.wrapping_add(1);
    }
    out.truncate(length);
    out
}

fn xor_into(target: &mut [u8], mask: &[u8]) {
    for (byte, mask_byte) in target.iter_mut().zip(mask) {
        *byte ^= *mask_byte;
    }
}

/// Encode a message (<=214 bytes) with the deterministic SAP OAEP layout.
pub fn encode_initial_oaep(message: &[u8], seed: &[u8]) -> Result<[u8; 256]> {
    if message.len() > 214 {
        return Err(Error::new("message too long for SAP OAEP"));
    }
    if seed.len() != 20 {
        return Err(Error::new("OAEP seed must be 20 bytes"));
    }
    let label_hash = sha1(b"");
    let mut database = vec![0u8; 235];
    database[..20].copy_from_slice(&label_hash);
    let payload_start = database.len() - message.len() - 1;
    database[payload_start] = 1;
    database[payload_start + 1..].copy_from_slice(message);
    let db_mask = mgf1_sha1(seed, 235);
    xor_into(&mut database, &db_mask);
    let seed_mask = mgf1_sha1(&database, 20);
    let mut masked_seed = [0u8; 20];
    for index in 0..20 {
        masked_seed[index] = seed[index] ^ seed_mask[index];
    }
    let mut encoded = [0u8; 256];
    encoded[0] = 0;
    encoded[1..21].copy_from_slice(&masked_seed);
    encoded[21..].copy_from_slice(&database);
    Ok(encoded)
}

fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let digest = sha1(key);
        key_block[..20].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    let ipad: Vec<u8> = key_block.iter().map(|b| b ^ 0x36).collect();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha1::new();
    let opad: Vec<u8> = key_block.iter().map(|b| b ^ 0x5c).collect();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// Assemble the 354-byte SAP initial request packet.
pub fn assemble_initial_request(
    key_identifier: &[u8],
    rsa_block: &[u8],
    iv: &[u8],
    encrypted: &[u8],
    authentication_key: &[u8],
) -> Result<Vec<u8>> {
    if key_identifier.len() != 8 {
        return Err(Error::new("key identifier must be 8 bytes"));
    }
    if rsa_block.len() != 256 {
        return Err(Error::new("RSA block must be 256 bytes"));
    }
    if iv.len() != 16 {
        return Err(Error::new("initial request IV must be 16 bytes"));
    }
    if encrypted.len() != 48 {
        return Err(Error::new("encrypted payload must be 48 bytes"));
    }
    if authentication_key.len() != 20 {
        return Err(Error::new("authentication key must be 20 bytes"));
    }
    let mut packet = vec![0u8; PACKET_LEN];
    packet[0] = 1;
    packet[1] = 8;
    packet[2..10].copy_from_slice(key_identifier);
    packet[10..266].copy_from_slice(rsa_block);
    packet[266..282].copy_from_slice(iv);
    packet[285] = 48;
    packet[286..334].copy_from_slice(encrypted);
    packet[334..354].copy_from_slice(&hmac_sha1(authentication_key, encrypted));
    Ok(packet)
}

/// Encrypt an encoded RSA block under `modulus` and `exponent`.
pub fn rsa_public(block: &[u8], modulus: &[u8], exponent: u32) -> Result<Vec<u8>> {
    let value = BigUint::from_bytes_be(block);
    let modulus_value = BigUint::from_bytes_be(modulus);
    if value >= modulus_value {
        return Err(Error::new("RSA input must be smaller than the modulus"));
    }
    let result = value.modpow(&BigUint::from(exponent), &modulus_value);
    let bytes = result.to_bytes_be();
    if bytes.len() > modulus.len() {
        return Err(Error::new("RSA output exceeds the modulus length"));
    }
    let mut out = vec![0u8; modulus.len()];
    out[modulus.len() - bytes.len()..].copy_from_slice(&bytes);
    Ok(out)
}
