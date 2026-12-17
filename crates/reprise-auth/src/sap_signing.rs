//! SAP request signing: session blob framing and AES-CBC authenticator.
//!
//! Rust port of hiro/auth/sap_signing.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::adi_core::aes_block_decrypt;
use crate::backend::expand_aes128_key;

pub const MIN_BLOB: usize = 448;
pub const MAX_BLOB: usize = 464;
pub const MAX_BODY: usize = 1048576;

/// Compute the 20-byte SHA-1 digest over the session blob and request body.
pub fn request_digest(session_blob: &[u8], body: &[u8]) -> Result<[u8; 20]> {
    if session_blob.len() != MIN_BLOB && session_blob.len() != MAX_BLOB {
        return Err(Error::new("unsupported SAP session blob length"));
    }
    if body.len() > MAX_BODY {
        return Err(Error::new("SAP request body is too large"));
    }
    let mut hasher = Sha1::new();
    hasher.update(session_blob);
    hasher.update(body);
    Ok(hasher.finalize().into())
}

/// Build the 32-byte authenticator message: digest followed by 12 zero bytes.
pub fn authenticator_message(session_blob: &[u8], body: &[u8]) -> Result<[u8; 32]> {
    let digest = request_digest(session_blob, body)?;
    let mut message = [0u8; 32];
    message[..20].copy_from_slice(&digest);
    Ok(message)
}

/// Compute the 16-byte authenticator by CBC-decrypting the digest message with the nonce IV.
pub fn request_authenticator(
    session_key: &[u8],
    nonce: &[u8],
    session_blob: &[u8],
    body: &[u8],
) -> Result<[u8; 16]> {
    if session_key.len() != 16 {
        return Err(Error::new("session key must be 16 bytes"));
    }
    if nonce.len() != 16 {
        return Err(Error::new("nonce must be 16 bytes"));
    }
    let message = authenticator_message(session_blob, body)?;
    let mut previous: [u8; 16] = nonce.try_into().unwrap();
    for block in message.chunks_exact(16) {
        let mut xored = [0u8; 16];
        for index in 0..16 {
            xored[index] = previous[index] ^ block[index];
        }
        previous = aes_block_decrypt(session_key, &xored)?;
    }
    Ok(previous)
}

/// Assemble the signed SAP signature blob: `02 | nonce | authenticator | len(blob) | blob`.
pub fn assemble_signature(
    nonce: &[u8],
    authenticator: &[u8],
    session_blob: &[u8],
) -> Result<Vec<u8>> {
    if nonce.len() != 16 {
        return Err(Error::new("SAP nonce must be 16 bytes"));
    }
    if authenticator.len() != 16 {
        return Err(Error::new("SAP authenticator must be 16 bytes"));
    }
    if session_blob.len() != MIN_BLOB && session_blob.len() != MAX_BLOB {
        return Err(Error::new("unsupported SAP session blob length"));
    }
    let mut out = Vec::with_capacity(4 + 16 + 16 + 4 + session_blob.len());
    out.push(2);
    out.extend_from_slice(nonce);
    out.extend_from_slice(authenticator);
    out.extend_from_slice(&(session_blob.len() as u32).to_be_bytes());
    out.extend_from_slice(session_blob);
    Ok(out)
}

/// Sign a request body with the established SAP session key, nonce, and session blob.
pub fn sign_request(
    session_key: &[u8],
    nonce: &[u8],
    session_blob: &[u8],
    body: &[u8],
) -> Result<Vec<u8>> {
    if session_key.len() != 16 || nonce.len() != 16 {
        return Err(Error::new("SAP session key and nonce must be 16 bytes"));
    }
    expand_aes128_key(session_key)?;
    let authenticator = request_authenticator(session_key, nonce, session_blob, body)?;
    assemble_signature(nonce, &authenticator, session_blob)
}
