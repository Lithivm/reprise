//! Bound ADI state file envelope, body serialization, encryption, and MAC verification.
//!
//! Rust port of hiro/auth/state_file.py (AGPL-3.0, reimplemented).

use std::sync::OnceLock;

use reprise_crypto::{Error, Result};
use sha1::{Digest, Sha1};

use crate::adi_core::{aes_block_decrypt, aes_block_encrypt};
use crate::adi_state::StateBody;
use reprise_crypto::md5::md5;
use crate::tables::{
    ADI_DATA_TABLES_HPP_STATE_BODY_OUTPUT_MASK,
    ADI_DATA_TABLES_HPP_STATE_FILE_TAG_KEY_BASE_MESSAGE, ADI_PARAMETERS_CPP_STATE_DATA,
};

pub const STATE_DATA: [u8; 276] = ADI_PARAMETERS_CPP_STATE_DATA;
pub const STATE_BODY_OUTPUT_MASK: [u8; 16] = ADI_DATA_TABLES_HPP_STATE_BODY_OUTPUT_MASK;
pub const TAG_KEY_BASE: [u8; 48] = ADI_DATA_TABLES_HPP_STATE_FILE_TAG_KEY_BASE_MESSAGE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateParameters {
    pub program_key: [u8; 16],
    pub input_whitening: [u8; 16],
    pub output_whitening: [u8; 16],
    pub field_mask: [u8; 16],
    pub outer_tag: u32,
    pub record_tags: [u32; 6],
}

fn decode_state_parameters() -> Result<StateParameters> {
    if STATE_DATA.len() < 92 {
        return Err(Error::new("state parameter blob is truncated"));
    }
    let mut offset = 0usize;
    let mut take = |size: usize| -> &[u8] {
        let value = &STATE_DATA[offset..offset + size];
        offset += size;
        value
    };
    let program_key: [u8; 16] = take(16).try_into().unwrap();
    let input_whitening: [u8; 16] = take(16).try_into().unwrap();
    let output_whitening: [u8; 16] = take(16).try_into().unwrap();
    let field_mask: [u8; 16] = take(16).try_into().unwrap();
    let outer_tag = u32::from_be_bytes(take(4).try_into().unwrap());
    let mut record_tags = [0u32; 6];
    for tag in &mut record_tags {
        *tag = u32::from_be_bytes(take(4).try_into().unwrap());
    }
    Ok(StateParameters {
        program_key,
        input_whitening,
        output_whitening,
        field_mask,
        outer_tag,
        record_tags,
    })
}

static STATE_PARAMETERS: OnceLock<StateParameters> = OnceLock::new();

/// Decode and return the static state parameters descriptor.
pub fn state_parameters() -> &'static StateParameters {
    STATE_PARAMETERS.get_or_init(|| decode_state_parameters().expect("valid state parameters"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateFileView {
    pub version: u32,
    pub prefix: Vec<u8>,
    pub iv: [u8; 16],
    pub ciphertext: Vec<u8>,
    pub authentication_tag: Vec<u8>,
}

/// Parse a raw bound ADI state file envelope into a `StateFileView`.
pub fn parse_state_file(data: &[u8]) -> Result<StateFileView> {
    let minimum = 8 + 16 + 16 + 20;
    if data.len() < minimum {
        return Err(Error::new("truncated ADI state file"));
    }
    let version = u32::from_be_bytes(data[0..4].try_into().unwrap());
    if version != 1 && version != 3 {
        return Err(Error::new("unsupported ADI state file version"));
    }
    let prefix_size = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
    if prefix_size > data.len() - minimum {
        return Err(Error::new("ADI state prefix exceeds the file boundary"));
    }
    let iv_offset = 8 + prefix_size;
    let ciphertext_offset = iv_offset + 16;
    let tag_offset = data.len() - 20;
    let ciphertext_size = tag_offset - ciphertext_offset;
    if ciphertext_size == 0 || ciphertext_size % 16 != 0 {
        return Err(Error::new(
            "ADI ciphertext is not a complete sequence of blocks",
        ));
    }
    Ok(StateFileView {
        version,
        prefix: data[8..8 + prefix_size].to_vec(),
        iv: data[iv_offset..ciphertext_offset].try_into().unwrap(),
        ciphertext: data[ciphertext_offset..tag_offset].to_vec(),
        authentication_tag: data[tag_offset..].to_vec(),
    })
}

/// Unmask and parse a serialized ADI state body into a `StateBody`.
pub fn parse_state_body_with(
    encoded: &[u8],
    parameters: &StateParameters,
) -> Result<StateBody> {
    if encoded.len() < 16 || encoded.len() % 16 != 0 {
        return Err(Error::new("invalid ADI body alignment"));
    }
    let data: Vec<u8> = encoded
        .iter()
        .enumerate()
        .map(|(index, byte)| byte ^ parameters.field_mask[index % 16])
        .collect();
    let number = |offset: usize| -> u32 {
        u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
    };
    if number(0) != 1 || number(4) != parameters.outer_tag {
        return Err(Error::new("unsupported ADI body header"));
    }
    let area_size = number(8) as usize;
    if area_size > data.len() - 12 || data.len() - 12 - area_size > 15 {
        return Err(Error::new("invalid ADI body record area"));
    }
    let end = 12 + area_size;
    let mut cursor = 12usize;
    let mut profile: Option<u64> = None;
    let mut fields: std::collections::BTreeMap<u32, Vec<u8>> = std::collections::BTreeMap::new();
    while cursor + 8 <= end {
        let tag = number(cursor);
        let size = number(cursor + 4) as usize;
        cursor += 8;
        if cursor + size > end {
            return Err(Error::new("ADI record exceeds the body area"));
        }
        let value = data[cursor..cursor + size].to_vec();
        cursor += size;
        if tag == parameters.record_tags[0] && size == 8 {
            profile = Some(value.iter().fold(0u64, |acc, b| (acc << 8) | *b as u64));
        } else {
            fields.insert(tag, value);
        }
    }
    let tags = parameters.record_tags;
    let Some(profile) = profile else {
        return Err(Error::new("missing or unsupported ADI body record"));
    };
    let profile_data = fields
        .get(&tags[1])
        .cloned()
        .ok_or_else(|| Error::new("missing or unsupported ADI body record"))?;
    let secondary = fields
        .get(&tags[2])
        .cloned()
        .ok_or_else(|| Error::new("missing or unsupported ADI body record"))?;
    let encrypted_seed = fields
        .get(&tags[3])
        .cloned()
        .ok_or_else(|| Error::new("missing or unsupported ADI body record"))?;
    let extra = fields
        .get(&tags[5])
        .cloned()
        .ok_or_else(|| Error::new("missing or unsupported ADI body record"))?;
    let option = fields.get(&tags[4]).map(|value| {
        value.iter().fold(0i64, |acc, b| (acc << 8) | *b as i64)
    });
    Ok(StateBody {
        profile,
        profile_data,
        secondary,
        encrypted_seed,
        extra_data: extra,
        option,
    })
}

/// Unmask and parse a serialized ADI state body using the default parameters.
pub fn parse_state_body(encoded: &[u8]) -> Result<StateBody> {
    parse_state_body_with(encoded, state_parameters())
}

/// Decrypt a block-aligned state body ciphertext under `key` and `iv`.
pub fn decode_state_file_body(ciphertext: &[u8], key: &[u8], iv: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(Error::new(
            "state-file body must contain complete AES blocks",
        ));
    }
    if iv.len() != 16 {
        return Err(Error::new("IV must be 16 bytes"));
    }
    let mut previous: [u8; 16] = iv.try_into().unwrap();
    let mut out = vec![0u8; ciphertext.len()];
    for offset in (0..ciphertext.len()).step_by(16) {
        let block = &ciphertext[offset..offset + 16];
        let plain = aes_block_decrypt(key, block)?;
        for index in 0..16 {
            out[offset + index] =
                plain[index] ^ previous[index] ^ STATE_BODY_OUTPUT_MASK[index];
        }
        previous.copy_from_slice(block);
    }
    Ok(out)
}

/// Compute the 20-byte authentication tag for a state file envelope.
pub fn compute_state_file_tag(data: &[u8], key: &[u8]) -> Result<[u8; 20]> {
    if data.len() < 24 {
        return Err(Error::new("truncated ADI state file"));
    }
    let digest = Sha1::digest(&data[4..data.len() - 20]);
    let first = aes_block_encrypt(key, &digest[..16])?;
    let mut tag = [0u8; 20];
    tag[..16].copy_from_slice(&first);
    tag[16..].copy_from_slice(&digest[16..20]);
    Ok(tag)
}

/// Verify the trailing 20-byte authentication tag of `data` against `key`.
pub fn verify_state_file_tag(data: &[u8], key: &[u8]) -> Result<bool> {
    let view = parse_state_file(data)?;
    let expected = compute_state_file_tag(data, key)?;
    Ok(expected.as_slice() == view.authentication_tag.as_slice())
}

/// Derive the 16-byte tag authentication key from a 16-byte first-stage digest.
pub fn derive_state_file_tag_key(digest: &[u8]) -> Result<[u8; 16]> {
    if digest.len() != 16 {
        return Err(Error::new("first-stage digest must be 16 bytes"));
    }
    let mut message = TAG_KEY_BASE.to_vec();
    for index in 0..16 {
        message[16 + index] ^= digest[index];
    }
    Ok(md5(&message))
}

/// Derive the 16-byte state-body AES key from a 16-byte first-stage digest.
pub fn derive_state_file_body_key_with(
    digest: &[u8],
    parameters: &StateParameters,
) -> Result<[u8; 16]> {
    if digest.len() != 16 {
        return Err(Error::new("first-stage digest must be 16 bytes"));
    }
    let mut block = [0u8; 16];
    for index in 0..16 {
        block[index] = digest[index] ^ parameters.input_whitening[index];
    }
    let key = aes_block_encrypt(&parameters.program_key, &block)?;
    let mut out = [0u8; 16];
    for index in 0..16 {
        out[index] = key[index] ^ parameters.output_whitening[index];
    }
    Ok(out)
}

pub fn derive_state_file_body_key(digest: &[u8]) -> Result<[u8; 16]> {
    derive_state_file_body_key_with(digest, state_parameters())
}

/// Authenticate and decrypt a bound ADI state file using `digest`.
pub fn decode_bound_state_file_with(
    digest: &[u8],
    data: &[u8],
    parameters: &StateParameters,
) -> Result<Vec<u8>> {
    let view = parse_state_file(data)?;
    let tag_key = derive_state_file_tag_key(digest)?;
    if !verify_state_file_tag(data, &tag_key)? {
        return Err(Error::new("ADI state-file authentication failed"));
    }
    let body_key = derive_state_file_body_key_with(digest, parameters)?;
    decode_state_file_body(&view.ciphertext, &body_key, &view.iv)
}

pub fn decode_bound_state_file(digest: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    decode_bound_state_file_with(digest, data, state_parameters())
}

/// Extract the 32-bit profile hash from an `adi-<hex>.pb` filename.
pub fn state_file_profile_hash(name: &str) -> Result<Option<u32>> {
    if name == "adi.pb" {
        return Ok(None);
    }
    if name.len() != 15 || !name.starts_with("adi-") || !name.ends_with(".pb") {
        return Err(Error::new("invalid ADI state-file name"));
    }
    u32::from_str_radix(&name[4..12], 16)
        .map(Some)
        .map_err(|_| Error::new("invalid ADI state-file name"))
}
