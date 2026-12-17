//! SAP session lifecycle: initial RSA-OAEP setup request, reply decoding, and signing.
//!
//! Rust port of hiro/auth/sap.py (AGPL-3.0, reimplemented).

use rand::RngCore;
use reprise_crypto::{Error, Result};

use crate::adi_core::aes_block_encrypt;
use crate::sap_certificate::certificate_parameters;
use crate::sap_core::KeyMaterialParameters;
use crate::sap_initial::{
    assemble_initial_request, encode_initial_oaep, encrypt_initial_payload, rsa_public,
};
use crate::sap_session::{decode_session_keys, mac_parameters, DECODER_CONSTANTS};
use crate::sap_signing::sign_request;
use crate::tables::{
    SAP_DATA_SESSION_HPP_PAYLOAD_PADDING, SAP_SESSION_BLOB_HPP_PATTERN,
};

pub const REPLY_LEN: usize = 1428;
pub const MATERIAL_LEN: usize = 1248;
pub const TICKET_OFFSET: usize = 1269;
pub const PROFILE_CERT_LEN: usize = 256;

pub const PAYLOAD_PADDING: [u8; 11] = SAP_DATA_SESSION_HPP_PAYLOAD_PADDING;
pub const PROFILE_PATTERN: [u8; 3] = SAP_SESSION_BLOB_HPP_PATTERN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SapEntropy {
    pub initial: Vec<u8>,
    pub profile: Vec<u8>,
    pub certificate: Vec<u8>,
}

impl SapEntropy {
    /// Generate fresh OS-random entropy buffers for SAP initialization.
    pub fn random() -> SapEntropy {
        let mut initial = vec![0u8; 104];
        rand::rngs::OsRng.fill_bytes(&mut initial);
        let mut profile = vec![0u8; 33];
        rand::rngs::OsRng.fill_bytes(&mut profile);
        let mut certificate = vec![0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut certificate);
        for byte in &mut certificate {
            while *byte == 0 {
                let mut scratch = [0u8; 1];
                rand::rngs::OsRng.fill_bytes(&mut scratch);
                *byte = scratch[0];
            }
        }
        SapEntropy {
            initial,
            profile,
            certificate,
        }
    }
}

/// Slice a 16..32-byte profile info buffer from 33 bytes of entropy.
pub fn make_profile_info(entropy: &[u8]) -> Result<Vec<u8>> {
    if entropy.len() != 33 {
        return Err(Error::new("expected SAP profile entropy33"));
    }
    let size = 16 + (entropy[32] as usize) % 17;
    Ok(entropy[..size].to_vec())
}

/// Build the 256-byte SAP profile certificate blob from the repeating pattern.
pub fn make_profile_certificate() -> [u8; PROFILE_CERT_LEN] {
    let mut out = [0u8; PROFILE_CERT_LEN];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = PROFILE_PATTERN[index % PROFILE_PATTERN.len()];
    }
    out
}

/// Assemble and pad the SAP session blob carried in subsequent request signatures.
pub fn make_session_blob(
    certificate: &[u8],
    profile_info: &[u8],
    profile_key: &[u8],
    server_ticket: &[u8],
    device_type: u32,
) -> Result<Vec<u8>> {
    if certificate.len() != PROFILE_CERT_LEN {
        return Err(Error::new("expected a 256-byte profile certificate"));
    }
    if !(16..=32).contains(&profile_info.len()) {
        return Err(Error::new("profile info must be 16..32 bytes"));
    }
    if profile_key.len() != 16 {
        return Err(Error::new("profile key must be 16 bytes"));
    }
    if server_ticket.len() != 159 {
        return Err(Error::new("server ticket must be 159 bytes"));
    }
    let size = (432 + profile_info.len() + 15) & !15;
    let mut out = vec![0u8; size];
    let mut cursor = 0usize;
    let append = |out: &mut Vec<u8>, cursor: &mut usize, value: &[u8]| {
        out[*cursor..*cursor + value.len()].copy_from_slice(value);
        *cursor += value.len();
    };
    let append_length = |out: &mut Vec<u8>, cursor: &mut usize, value: usize| {
        out[*cursor..*cursor + 4].copy_from_slice(&(value as u32).to_be_bytes());
        *cursor += 4;
    };
    out[cursor] = 3;
    cursor += 1;
    append_length(&mut out, &mut cursor, device_type as usize);
    append_length(&mut out, &mut cursor, certificate.len());
    append(&mut out, &mut cursor, certificate);
    append_length(&mut out, &mut cursor, profile_info.len());
    let encrypted_profile = aes_block_encrypt(profile_key, &profile_info[..16])?;
    append(&mut out, &mut cursor, &encrypted_profile);
    append(&mut out, &mut cursor, &profile_info[16..]);
    append_length(&mut out, &mut cursor, server_ticket.len());
    append(&mut out, &mut cursor, server_ticket);
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct SapSession {
    pub device_type: u32,
    pub identifier: [u8; 8],
    pub loader: Vec<u8>,
    pub setup_nonce: Vec<u8>,
    pub profile: Vec<u8>,
    pub certificate: Vec<u8>,
    pub request: Vec<u8>,
    pub mac: Vec<u8>,
    pub blob: Vec<u8>,
}

impl SapSession {
    pub fn new(
        certificate_container: &[u8],
        entropy: Option<&SapEntropy>,
        device_type: u32,
    ) -> Result<SapSession> {
        let owned;
        let entropy = match entropy {
            Some(entropy) => entropy,
            None => {
                owned = SapEntropy::random();
                &owned
            }
        };
        let parameters = certificate_parameters(certificate_container)?;
        if entropy.initial.len() != 104 {
            return Err(Error::new("SAP entropy must carry 104 initial bytes"));
        }
        let data = &entropy.initial;
        let loader = data[56..72].to_vec();
        let setup_nonce = data[72..88].to_vec();
        let profile = make_profile_info(&entropy.profile)?;
        let certificate = make_profile_certificate().to_vec();
        let oaep = encode_initial_oaep(&data[..36], &data[36..56])?;
        let rsa_block = rsa_public(&oaep, &parameters.modulus, 65537)?;
        let ciphertext = encrypt_initial_payload(
            &loader,
            &setup_nonce,
            &PAYLOAD_PADDING,
            &data[..16],
            &data[88..104],
            device_type,
        )?;
        let request = assemble_initial_request(
            &parameters.identifier,
            &rsa_block,
            &data[88..104],
            &ciphertext,
            &data[16..36],
        )?;
        Ok(SapSession {
            device_type,
            identifier: parameters.identifier,
            loader,
            setup_nonce,
            profile,
            certificate,
            request,
            mac: Vec::new(),
            blob: Vec::new(),
        })
    }

    /// Return `true` once `finish()` has established the SAP session blob.
    pub fn ready(&self) -> bool {
        !self.blob.is_empty()
    }

    /// Process the 1428-byte SAP setup reply and establish signing keys and blob.
    pub fn finish(&mut self, reply: &[u8]) -> Result<()> {
        if self.ready() {
            return Err(Error::new("SAP session is already completed"));
        }
        if reply.len() != REPLY_LEN || reply[0] != 2 {
            return Err(Error::new("unsupported SAP setup reply framing"));
        }
        if reply[17] != 0 || reply[18] != 0 || reply[19] != 4 || reply[20] != 0xE0 {
            return Err(Error::new("unsupported SAP setup reply framing"));
        }
        let loader = KeyMaterialParameters {
            key: self.loader.as_slice().try_into().unwrap(),
            iv: reply[1..17].try_into().unwrap(),
            input_mask: DECODER_CONSTANTS[0..16].try_into().unwrap(),
            output_mask: DECODER_CONSTANTS[16..32].try_into().unwrap(),
        };
        let position_mask = &DECODER_CONSTANTS[32..48];
        let parameters = mac_parameters(&DECODER_CONSTANTS)?;
        let pair_masks = &DECODER_CONSTANTS[596..596 + 2304];
        let (mac, profile_key) = decode_session_keys(
            &reply[21..21 + MATERIAL_LEN],
            &loader,
            position_mask,
            &parameters,
            pair_masks,
            &self.setup_nonce,
        )?;
        self.mac = mac.to_vec();
        self.blob = make_session_blob(
            &self.certificate,
            &self.profile,
            &profile_key,
            &reply[TICKET_OFFSET..],
            self.device_type,
        )?;
        Ok(())
    }

    /// Sign a request `body` with the established SAP session key and blob.
    pub fn sign(&self, body: &[u8], nonce: Option<&[u8]>) -> Result<Vec<u8>> {
        if !self.ready() {
            return Err(Error::new("SAP session is not established"));
        }
        let generated: Vec<u8>;
        let nonce = match nonce {
            Some(nonce) => nonce,
            None => {
                generated = random_nonce();
                generated.as_slice()
            }
        };
        sign_request(&self.mac, nonce, &self.blob, body)
    }
}

fn random_nonce() -> Vec<u8> {
    let mut nonce = vec![0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    nonce
}
