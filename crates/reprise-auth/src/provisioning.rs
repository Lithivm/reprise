//! ADI provisioning response key decoding and PTM packet decryption helpers.
//!
//! Rust port of hiro/auth/provisioning.py (AGPL-3.0, reimplemented).

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::adi_core::{aes_block_decrypt, aes_block_encrypt};
use crate::backend::expand_aes128_key;

pub const PTM_LENGTHS: [usize; 4] = [311, 375, 487, 503];
pub const PTM_MARKER: u32 = 0xED9281D8;

/// Single source-byte linear column entry within a provisioning `MatrixCodec`.
#[derive(Debug, Clone)]
pub struct MatrixColumn {
    pub source_byte: u8,
    pub row_mask: u8,
    pub column_map: [u8; 8],
}

/// Affine 8x8 matrix decoder specification for provisioning response keys.
#[derive(Debug, Clone)]
pub struct MatrixCodec {
    pub offset: u8,
    pub basis_offset: [u8; 8],
    pub columns: [MatrixColumn; 8],
}

/// Parameters required to reconstruct the AES round keys from SPIM material.
#[derive(Debug, Clone)]
pub struct ResponseKeyParameters {
    pub input_matrix_codecs: [MatrixCodec; 4],
    pub encoded_key_maps: [[u8; 8]; 4],
    pub decoded_key_maps: [[u8; 8]; 4],
    pub round_key_masks: [u8; 176],
}

/// AES-CBC key and IV used to decrypt a 240-byte SPIM ciphertext.
#[derive(Debug, Clone)]
pub struct SpimParameters {
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

/// Combined SPIM, response-key, and key-derivation parameters for PTM payloads.
#[derive(Debug, Clone)]
pub struct EndParameters {
    pub spim: SpimParameters,
    pub response_key: ResponseKeyParameters,
    pub key_derivation_key: [u8; 16],
}

/// Payload decryption and packet authentication parameters for PTM responses.
#[derive(Debug, Clone)]
pub struct EndPacketParameters {
    pub payload: EndParameters,
    pub authentication_key: [u8; 16],
}

/// Apply an 8-byte GF(2) linear map `basis` to a single byte `value`.
pub fn apply_linear(basis: &[u8], value: u8) -> u8 {
    let mut result = 0u8;
    for bit in 0..8 {
        if (value >> bit) & 1 != 0 {
            result ^= basis[bit];
        }
    }
    result
}

/// Invert an invertible 8x8 bit matrix over GF(2) via Gaussian elimination.
pub fn invert_provisioning_byte_map(basis: &[u8]) -> Result<[u8; 8]> {
    if basis.len() != 8 {
        return Err(Error::new("a byte linear map needs eight columns"));
    }
    let mut rows = [0u16; 8];
    for (row, slot) in rows.iter_mut().enumerate() {
        let mut value = 1u16 << (8 + row);
        for (column, &basis_value) in basis.iter().enumerate() {
            if basis_value & (1 << row) != 0 {
                value |= 1 << column;
            }
        }
        *slot = value;
    }
    for column in 0..8 {
        let mut pivot = column;
        while pivot < 8 && (rows[pivot] & (1 << column)) == 0 {
            pivot += 1;
        }
        if pivot == 8 {
            return Err(Error::new("the linear map is singular"));
        }
        rows.swap(column, pivot);
        for row in 0..8 {
            if row != column && (rows[row] & (1 << column)) != 0 {
                rows[row] ^= rows[column];
            }
        }
    }
    let mut inverse = [0u8; 8];
    for column in 0..8 {
        for row in 0..8 {
            if rows[row] & (1 << (8 + column)) != 0 {
                inverse[column] |= 1 << row;
            }
        }
    }
    Ok(inverse)
}

/// Expand the 64-byte encoded matrix block into four 8-byte GF(2) matrices.
pub fn decode_response_input_matrices(
    encoded: &[u8],
    parameters: &ResponseKeyParameters,
) -> Result<[[u8; 8]; 4]> {
    if encoded.len() != 64 {
        return Err(Error::new("expected a 64-byte matrix block"));
    }
    let mut result = [[0u8; 8]; 4];
    for (slot, codec) in result.iter_mut().zip(parameters.input_matrix_codecs.iter()) {
        let mut basis = codec.basis_offset;
        for column in codec.columns.iter() {
            if column.source_byte as usize >= encoded.len() {
                return Err(Error::new("SPIM matrix codec has an invalid source byte"));
            }
            let image = apply_linear(&column.column_map, encoded[column.source_byte as usize]);
            for bit in 0..8 {
                if column.row_mask & (1 << bit) != 0 {
                    basis[bit] ^= image;
                }
            }
        }
        *slot = basis;
    }
    Ok(result)
}

/// Recover and verify the 11 AES-128 round keys from 240 bytes of SPIM material.
pub fn decode_response_round_keys(
    material: &[u8],
    parameters: &ResponseKeyParameters,
) -> Result<[[u8; 16]; 11]> {
    if material.len() != 240 {
        return Err(Error::new("expected 240 bytes of SPIM response material"));
    }
    let matrices = decode_response_input_matrices(&material[176..240], parameters)?;
    let mut inverses = [[0u8; 8]; 4];
    for (slot, matrix) in inverses.iter_mut().zip(matrices.iter()) {
        *slot = invert_provisioning_byte_map(matrix)?;
    }
    let mut schedule = [[0u8; 16]; 11];
    for (position, &mask) in parameters.round_key_masks.iter().enumerate() {
        let row = position % 4;
        let encoded = apply_linear(&parameters.encoded_key_maps[row], material[position]) ^ mask;
        let decoded = apply_linear(&inverses[row], encoded);
        schedule[position / 16][position % 16] =
            apply_linear(&parameters.decoded_key_maps[row], decoded);
    }
    let expected = expand_aes128_key(&schedule[0])?;
    if schedule != expected {
        return Err(Error::new(
            "SPIM response round keys do not form an AES-128 schedule",
        ));
    }
    Ok(schedule)
}

/// Return the base 16-byte AES-128 response key decoded from SPIM material.
pub fn decode_response_key(
    material: &[u8],
    parameters: &ResponseKeyParameters,
) -> Result<[u8; 16]> {
    Ok(decode_response_round_keys(material, parameters)?[0])
}

/// Decrypt a 240-byte SPIM ciphertext using `parameters`.
pub fn decode_spim_material(ciphertext: &[u8], parameters: &SpimParameters) -> Result<[u8; 240]> {
    if ciphertext.len() != 240 {
        return Err(Error::new("expected 240 SPIM ciphertext bytes"));
    }
    let mut previous = parameters.iv;
    let mut output = [0u8; 240];
    for offset in (0..240).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plaintext = aes_block_decrypt(&parameters.key, block)?;
        for index in 0..16 {
            output[offset + index] = plaintext[index] ^ previous[index];
        }
        previous.copy_from_slice(block);
    }
    Ok(output)
}

/// Derive the 16-byte PTM payload decryption key from `spim_ciphertext` and `trust_key`.
pub fn derive_end_payload_key(
    spim_ciphertext: &[u8],
    trust_key: &[u8],
    parameters: &EndParameters,
) -> Result<[u8; 16]> {
    let material = decode_spim_material(spim_ciphertext, &parameters.spim)?;
    let response_key = decode_response_key(&material, &parameters.response_key)?;
    let intermediate = aes_block_encrypt(&response_key, trust_key)?;
    aes_block_encrypt(&parameters.key_derivation_key, &intermediate)
}

fn read_end_word(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}

/// Encrypt the first 16 bytes of a 20-byte SHA-1 digest with AES under `key`.
pub fn transform_end_digest(digest: &[u8], key: &[u8]) -> Result<[u8; 20]> {
    if digest.len() != 20 {
        return Err(Error::new("digest must be 20 bytes"));
    }
    let mut output = [0u8; 20];
    output[..16].copy_from_slice(&aes_block_encrypt(key, &digest[..16])?);
    output[16..].copy_from_slice(&digest[16..20]);
    Ok(output)
}

/// Return `true` if `packet` matches a supported version-4 PTM packet layout.
pub fn has_end_packet_format(packet: &[u8]) -> bool {
    if !PTM_LENGTHS.contains(&packet.len()) {
        return false;
    }
    let version = read_end_word(packet, 0);
    let payload_size = read_end_word(packet, 20);
    let marker = read_end_word(packet, packet.len() - 31);
    version == 4 && payload_size == (packet.len() - 55) as u32 && marker == PTM_MARKER
}

/// Compute the 20-byte transformed SHA-1 tag over the body of `packet`.
pub fn compute_end_packet_tag(packet: &[u8], key: &[u8]) -> Result<[u8; 20]> {
    if !PTM_LENGTHS.contains(&packet.len()) {
        return Err(Error::new("unsupported PTM version-4 packet length"));
    }
    let body = &packet[4..packet.len() - 27];
    let digest: [u8; 20] = Sha1::digest(body).into();
    transform_end_digest(&digest, key)
}

/// Validate the PTM packet framing and constant-time authentication tag.
pub fn verify_end_packet(packet: &[u8], key: &[u8]) -> bool {
    if !has_end_packet_format(packet) {
        return false;
    }
    let expected = match compute_end_packet_tag(packet, key) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let start = packet.len() - 27;
    let mut difference = 0u8;
    for (index, value) in expected.iter().enumerate() {
        difference |= value ^ packet[start + index];
    }
    difference == 0
}

/// Verify a PTM end packet and decrypt its payload using `spim_ciphertext` and `trust_key`.
pub fn decrypt_authenticated_end_packet(
    spim_ciphertext: &[u8],
    packet: &[u8],
    trust_key: &[u8],
    parameters: &EndPacketParameters,
) -> Result<Vec<u8>> {
    if !verify_end_packet(packet, &parameters.authentication_key) {
        return Err(Error::new(
            "PTM packet framing or authentication is invalid",
        ));
    }
    let key = derive_end_payload_key(spim_ciphertext, trust_key, &parameters.payload)?;
    let mut previous: [u8; 16] = packet[4..20].try_into().unwrap();
    let size = packet.len() - 55;
    let mut output = vec![0u8; size];
    for offset in (0..size).step_by(16) {
        let block = &packet[24 + offset..24 + offset + 16];
        let plaintext = aes_block_decrypt(&key, block)?;
        for index in 0..16usize.min(size - offset) {
            output[offset + index] = plaintext[index] ^ previous[index];
        }
        previous.copy_from_slice(block);
    }
    Ok(output)
}
