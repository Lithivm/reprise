//! Binary algorithm parameter decoders and cached state/store parameter loaders.
//!
//! Rust port of hiro/auth/parameters.py (AGPL-3.0, reimplemented).

use std::sync::OnceLock;

use reprise_crypto::{Error, Result};

use crate::tables::{ADI_PARAMETERS_CPP_STATE_DATA, ADI_PARAMETERS_CPP_STORE_DATA};

pub struct Reader<'a> {
    data: &'a [u8],
    cursor: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, cursor: 0 }
    }

    pub fn byte(&mut self) -> Result<u8> {
        if self.cursor >= self.data.len() {
            return Err(Error::new("truncated algorithm parameters"));
        }
        let value = self.data[self.cursor];
        self.cursor += 1;
        Ok(value)
    }

    pub fn word(&mut self) -> Result<u32> {
        let mut value = 0u32;
        for _ in 0..4 {
            value = (value << 8) | self.byte()? as u32;
        }
        Ok(value)
    }

    pub fn read(&mut self, size: usize) -> Result<Vec<u8>> {
        if size > self.data.len() - self.cursor {
            return Err(Error::new("truncated algorithm parameters"));
        }
        let value = self.data[self.cursor..self.cursor + size].to_vec();
        self.cursor += size;
        Ok(value)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.read(N)?.try_into().unwrap())
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyKey {
    pub program_key: [u8; 16],
    pub input_whitening: [u8; 16],
    pub output_whitening: [u8; 16],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    pub field_mask: [u8; 16],
    pub outer_tag: u32,
    pub record_tags: [u32; 6],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedCipher {
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinearMap {
    pub basis: [u8; 8],
}

impl LinearMap {
    /// Apply this GF(2) linear map to a single byte `value`.
    pub fn apply(&self, value: u8) -> u8 {
        let mut result = 0u8;
        for bit in 0..8 {
            if value & (1 << bit) != 0 {
                result ^= self.basis[bit];
            }
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondaryCipher {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub whitening: [u8; 16],
    pub output_maps: [LinearMap; 4],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixedKey {
    pub sources: [[u8; 3]; 16],
    pub offsets: [u8; 16],
    pub mapped_sources: LinearMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateParameters {
    pub body_key: BodyKey,
    pub schema: Schema,
    pub seed_cipher: SeedCipher,
    pub secondary_cipher: SecondaryCipher,
    pub mixed_key: MixedKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreParameters {
    pub body_key: BodyKey,
    pub schema: Schema,
    pub seed_cipher: SeedCipher,
    pub secondary_cipher: SecondaryCipher,
}

fn read_body_key(reader: &mut Reader<'_>) -> Result<BodyKey> {
    Ok(BodyKey {
        program_key: reader.read_array()?,
        input_whitening: reader.read_array()?,
        output_whitening: reader.read_array()?,
    })
}

fn read_schema(reader: &mut Reader<'_>) -> Result<Schema> {
    let field_mask = reader.read_array()?;
    let outer_tag = reader.word()?;
    let mut record_tags = [0u32; 6];
    for tag in &mut record_tags {
        *tag = reader.word()?;
    }
    Ok(Schema {
        field_mask,
        outer_tag,
        record_tags,
    })
}

fn read_secondary_cipher(reader: &mut Reader<'_>) -> Result<SecondaryCipher> {
    let key = reader.read_array()?;
    let iv = reader.read_array()?;
    let whitening = reader.read_array()?;
    let mut output_maps = [LinearMap { basis: [0u8; 8] }; 4];
    for map in &mut output_maps {
        *map = LinearMap {
            basis: reader.read_array()?,
        };
    }
    Ok(SecondaryCipher {
        key,
        iv,
        whitening,
        output_maps,
    })
}

fn read_state() -> Result<StateParameters> {
    let mut reader = Reader::new(&ADI_PARAMETERS_CPP_STATE_DATA);
    let body_key = read_body_key(&mut reader)?;
    let schema = read_schema(&mut reader)?;
    let seed_cipher = SeedCipher {
        key: reader.read_array()?,
        iv: reader.read_array()?,
    };
    let secondary_cipher = read_secondary_cipher(&mut reader)?;
    let mut sources = [[0u8; 3]; 16];
    for source in &mut sources {
        *source = reader.read_array()?;
    }
    let offsets = reader.read_array()?;
    let mapped_sources = LinearMap {
        basis: reader.read_array()?,
    };
    if reader.cursor() != reader.len() {
        return Err(Error::new(format!(
            "state parameters have {} unread bytes",
            reader.len() - reader.cursor()
        )));
    }
    Ok(StateParameters {
        body_key,
        schema,
        seed_cipher,
        secondary_cipher,
        mixed_key: MixedKey {
            sources,
            offsets,
            mapped_sources,
        },
    })
}

fn read_store(state: &StateParameters) -> Result<StoreParameters> {
    let mut reader = Reader::new(&ADI_PARAMETERS_CPP_STORE_DATA);
    let secondary_cipher = read_secondary_cipher(&mut reader)?;
    if reader.cursor() != reader.len() {
        return Err(Error::new("store parameters have unread bytes"));
    }
    Ok(StoreParameters {
        body_key: state.body_key.clone(),
        schema: state.schema.clone(),
        seed_cipher: state.seed_cipher.clone(),
        secondary_cipher,
    })
}

static STATE: OnceLock<StateParameters> = OnceLock::new();
static STORE: OnceLock<StoreParameters> = OnceLock::new();

/// Return the cached `StateParameters` instance.
pub fn state() -> &'static StateParameters {
    STATE.get_or_init(|| read_state().expect("valid built-in state parameters"))
}

/// Return the cached `StoreParameters` instance.
pub fn store() -> &'static StoreParameters {
    STORE.get_or_init(|| read_store(state()).expect("valid built-in store parameters"))
}
