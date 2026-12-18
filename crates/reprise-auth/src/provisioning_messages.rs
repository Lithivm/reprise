//! CPIM provisioning request message assembly and body encryption helpers.
//!
//! Rust port of hiro/auth/provisioning_messages.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha2::{Digest, Sha256};

use crate::adi_core::{aes_block_decrypt, aes_block_encrypt};

/// Random nonces and padding supplied by caller for a provisioning request body.
#[derive(Debug, Clone)]
pub struct BodyEntropy {
    pub session_random: Vec<u8>,
    pub first_nonce: Vec<u8>,
    pub second_nonce: Vec<u8>,
    pub padding: Vec<u8>,
}

impl BodyEntropy {
    pub fn validate(&self) -> Result<()> {
        if self.session_random.len() != 32 || self.first_nonce.len() != 20 {
            return Err(Error::new("invalid provisioning body entropy lengths"));
        }
        if self.second_nonce.len() != 20 || self.padding.len() != 12 {
            return Err(Error::new("invalid provisioning body entropy lengths"));
        }
        Ok(())
    }
}

/// AES-CBC key, IV, and 16-byte input mask for encrypting provisioning selector data.
#[derive(Debug, Clone)]
pub struct CipherParameters {
    pub key: Vec<u8>,
    pub iv: Vec<u8>,
    pub input_mask: Vec<u8>,
}

/// Build the 160-byte plaintext provisioning start body.
pub fn make_body(
    encrypted_material: &[u8],
    device_tag: &[u8],
    entropy: &BodyEntropy,
    dsid: u64,
    unix_seconds: u64,
    platform: u32,
) -> Result<Vec<u8>> {
    if encrypted_material.len() != 32 || device_tag.len() != 20 {
        return Err(Error::new(
            "expected 32 bytes of material and a 20-byte device tag",
        ));
    }
    entropy.validate()?;
    let mut body = vec![0u8; 160];
    body[0..4].copy_from_slice(&32u32.to_be_bytes());
    body[4..36].copy_from_slice(encrypted_material);
    body[36..40].copy_from_slice(&32u32.to_be_bytes());
    body[40..72].copy_from_slice(&entropy.session_random);
    body[72..92].copy_from_slice(device_tag);
    body[92..112].copy_from_slice(&entropy.first_nonce);
    body[112..132].copy_from_slice(&entropy.second_nonce);
    body[132..140].copy_from_slice(&dsid.to_be_bytes());
    body[140..144].copy_from_slice(&(unix_seconds as u32).to_be_bytes());
    body[144..148].copy_from_slice(&platform.to_be_bytes());
    body[148..160].copy_from_slice(&entropy.padding);
    Ok(body)
}

/// Encrypt a 32-byte provisioning input block under `parameters`.
pub fn encrypt_input(data: &[u8], parameters: &CipherParameters) -> Result<Vec<u8>> {
    if data.len() != 32 {
        return Err(Error::new("expected a 32-byte provisioning input"));
    }
    if parameters.iv.len() != 16 || parameters.input_mask.len() < 16 {
        return Err(Error::new("invalid provisioning cipher parameters"));
    }
    let mut previous: [u8; 16] = parameters.iv[..16].try_into().unwrap();
    let mut output = vec![0u8; 32];
    for offset in (0..32).step_by(16) {
        let mut block = [0u8; 16];
        for index in 0..16 {
            block[index] = data[offset + index]
                ^ parameters.input_mask[index]
                ^ previous[index];
        }
        previous = aes_block_encrypt(&parameters.key, &block)?;
        output[offset..offset + 16].copy_from_slice(&previous);
    }
    Ok(output)
}

/// Pack `nonce`, encrypted `response`, and `echoed_server_field` into a 276-byte CPIM packet.
pub fn assemble_cpim(nonce: &[u8], response: &[u8], echoed_server_field: &[u8]) -> Result<Vec<u8>> {
    if nonce.len() != 16 || response.len() != 192 || echoed_server_field.len() != 60 {
        return Err(Error::new("invalid CPIM field lengths"));
    }
    let mut packet = vec![0u8; 276];
    packet[3] = 5;
    packet[4..20].copy_from_slice(nonce);
    packet[23] = 160;
    packet[24..216].copy_from_slice(response);
    packet[216..276].copy_from_slice(echoed_server_field);
    Ok(packet)
}

/// Decrypt the 16-byte server challenge digest parameter using AES-ECB.
pub fn decrypt_digest_parameter(ciphertext: &[u8], key: &[u8]) -> Result<[u8; 16]> {
    if ciphertext.len() != 16 || key.len() != 16 {
        return Err(Error::new("digest parameter and key must be 16 bytes"));
    }
    aes_block_decrypt(key, ciphertext)
}

/// Compute the SHA-256 integrity tag over `ciphertext`, `parameter`, and `suffix`.
pub fn payload_digest(ciphertext: &[u8], parameter: &[u8], suffix: &[u8]) -> Result<[u8; 32]> {
    if ciphertext.len() != 160 || parameter.len() != 16 || suffix.len() != 24 {
        return Err(Error::new("invalid provisioning payload digest inputs"));
    }
    let mut hasher = Sha256::new();
    hasher.update(ciphertext);
    hasher.update(parameter);
    hasher.update(suffix);
    Ok(hasher.finalize().into())
}

/// Append the 32-byte `payload_digest` to the 160-byte encrypted response body.
pub fn make_payload(ciphertext: &[u8], parameter: &[u8], suffix: &[u8]) -> Result<Vec<u8>> {
    let digest = payload_digest(ciphertext, parameter, suffix)?;
    let mut output = Vec::with_capacity(ciphertext.len() + digest.len());
    output.extend_from_slice(ciphertext);
    output.extend_from_slice(&digest);
    Ok(output)
}

/// Encrypt the 160-byte provisioning start body using AES-CBC under `key` and `nonce`.
pub fn encrypt_response_body(plaintext: &[u8], key: &[u8], nonce: &[u8]) -> Result<Vec<u8>> {
    if plaintext.len() != 160 || nonce.len() != 16 {
        return Err(Error::new("expected a 160-byte body and a 16-byte nonce"));
    }
    let mut previous: [u8; 16] = nonce.try_into().unwrap();
    let mut output = vec![0u8; 160];
    for offset in (0..160).step_by(16) {
        let mut block = [0u8; 16];
        for index in 0..16 {
            block[index] = plaintext[offset + index] ^ previous[index];
        }
        previous = aes_block_encrypt(key, &block)?;
        output[offset..offset + 16].copy_from_slice(&previous);
    }
    Ok(output)
}
