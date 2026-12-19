//! Derive the per-account Classic media VM seed from account snapshot material.
//!
//! Port of hiro/classic_seed.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};

use crate::classic;
use crate::classic_keybag;
use crate::classic_seed_expand;
use crate::classic_sids;
use crate::error::{Error, Result};

pub const DESCRIPTOR_META_MASK: u64 = 0x3A26_23BB_4DD3_2B71;
const SINF_BLOCK_TAG: [u8; 4] = [0x04, 0x82, 0x01, 0x5c];

/// Validate the outer framing of an `IC-Info.sids` (0x000a0002) snapshot.
pub fn validate_sids_framing(ic_info_sids: &[u8]) -> Result<Vec<u8>> {
    let sids = ic_info_sids.to_vec();
    if sids.len() < 42 || sids.len() > 0x100000 {
        return Err(Error::new("invalid sids length"));
    }
    if sids[..4] != [0x00, 0x0a, 0x00, 0x02] {
        return Err(Error::new(
            "unsupported sids format; expected 0x000a0002",
        ));
    }
    let n = sids[4] as isize;
    if !(1..=16).contains(&n) {
        return Err(Error::new(
            "sids header length must be between 1 and 16",
        ));
    }
    let cipher_length = sids.len() as isize - 20 - (4 + n) - 1;
    let tail_len = sids[sids.len() - 21];
    if cipher_length <= 0 || cipher_length % 16 != 0 || !(1..=16).contains(&(tail_len as isize)) {
        return Err(Error::new("invalid sids ciphertext framing"));
    }
    Ok(sids)
}

/// Validate and normalize `(ic_info_sids, android_id, mid60)` account inputs.
pub fn validate_account_material(
    ic_info_sids: &[u8],
    android_id: &str,
    mid60: &[u8],
) -> Result<(Vec<u8>, String, Vec<u8>)> {
    if mid60.len() != 60 {
        return Err(Error::new(format!(
            "mid60 must be 60 bytes, got {}",
            mid60.len()
        )));
    }
    let sids = validate_sids_framing(ic_info_sids)?;
    Ok((sids, android_id.to_owned(), mid60.to_vec()))
}

/// Validate and normalize `(x16, context384, mid60)` account fields.
pub fn validate_account_fields(
    x16: &[u8],
    context384: &[u8],
    mid60: &[u8],
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>)> {
    if x16.len() != 16 {
        return Err(Error::new(format!(
            "x16 must be 16 bytes, got {}",
            x16.len()
        )));
    }
    if context384.len() != 384 {
        return Err(Error::new(format!(
            "context384 must be 384 bytes, got {}",
            context384.len()
        )));
    }
    if mid60.len() != 60 {
        return Err(Error::new(format!(
            "mid60 must be 60 bytes, got {}",
            mid60.len()
        )));
    }
    Ok((x16.to_vec(), context384.to_vec(), mid60.to_vec()))
}

/// Return `(meta10_raw, meta18_raw)` from a Classic sinf2 payload.
pub fn parse_sinf2_metadata(sinf2_bytes: &[u8]) -> Result<(u64, u64)> {
    let data = sinf2_bytes;
    let (mut pos, _) = classic::find_sinf_block(data);
    if pos < 0 {
        pos = find_subslice(data, &SINF_BLOCK_TAG)
            .map(|index| index as i64)
            .unwrap_or(-1);
    }
    if pos < 0 || (pos as usize) + 16 > data.len() {
        return Err(Error::new(
            "sinf2 does not contain the 04 82 01 5c block",
        ));
    }
    let pos = pos as usize;
    let key_id = u32::from_be_bytes(data[pos + 12..pos + 16].try_into().unwrap()) as u64;

    let metadata = classic::parse_sinf2_der_metadata(data);
    let user_id = if metadata.is_pkcs7 {
        match metadata.user_id {
            Some(user_id) => user_id,
            None => {
                return Err(Error::new(
                    "sinf2 PKCS#7 metadata is missing the user id integer",
                ))
            }
        }
    } else if let Some(user_id) = metadata.user_id {
        user_id
    } else {
        let values = fallback_user_ids(data);
        if values.len() != 1 {
            return Err(Error::new(format!(
                "sinf2 must carry one track metadata user id integer, found {} distinct values",
                values.len()
            )));
        }
        *values.iter().next().unwrap()
    };

    let meta10_raw = key_id ^ DESCRIPTOR_META_MASK;
    let meta18_raw = user_id ^ DESCRIPTOR_META_MASK;
    Ok((meta10_raw, meta18_raw))
}

fn find_subslice(data: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || data.len() < needle.len() {
        return None;
    }
    data.windows(needle.len()).position(|window| window == needle)
}

fn fallback_user_ids(data: &[u8]) -> std::collections::BTreeSet<u64> {
    let tags: [&[u8; 4]; 4] = [b"avc1", b"mp4a", b"c608", b"tx3g"];
    let mut values = std::collections::BTreeSet::new();
    let mut index = 0usize;
    while index + 5 <= data.len() {
        let tag = &data[index..index + 4];
        if tags.iter().any(|candidate| *candidate == tag) && data[index + 4] == 0x02 {
            let nbytes = data[index + 5] as usize;
            let start = index + 6;
            if (1..=8).contains(&nbytes) && start + nbytes <= data.len() {
                let mut value = 0u64;
                for byte in &data[start..start + nbytes] {
                    value = (value << 8) | (*byte as u64);
                }
                values.insert(value);
            }
            index += 6;
        } else {
            index += 1;
        }
    }
    values
}

/// Derive the 384-byte Classic media VM seed from decoded account fields.
pub fn derive_seed_for_account_fields(
    x16: &[u8],
    context384: &[u8],
    mid60: &[u8],
    sinf2_bytes: &[u8],
) -> Result<Vec<u8>> {
    let (x16_b, context_b, mid) = validate_account_fields(x16, context384, mid60)?;
    let (meta10_raw, meta18_raw) = parse_sinf2_metadata(sinf2_bytes)?;
    classic_seed_expand::derive_seed(&x16_b, &context_b, &mid, meta10_raw, meta18_raw)
}

/// Derive the 384-byte Classic media VM seed for `sinf2_bytes`.
pub fn derive_seed_for_sinf2(
    ic_info_sids: &[u8],
    android_id: &str,
    mid60: &[u8],
    sinf2_bytes: &[u8],
) -> Result<Vec<u8>> {
    if mid60.len() != 60 {
        return Err(Error::new(format!(
            "mid60 must be 60 bytes, got {}",
            mid60.len()
        )));
    }
    let (x16, context384) = classic_sids::derive_account_fields(ic_info_sids, android_id)?;
    derive_seed_for_account_fields(&x16, &context384, mid60, sinf2_bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SidsCacheKey {
    sids_sha: [u8; 32],
    android_id: String,
    mid_sha: [u8; 32],
    meta10: u64,
    meta18: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FieldsCacheKey {
    x16: Vec<u8>,
    context: Vec<u8>,
    mid: Vec<u8>,
    meta10: u64,
    meta18: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum SeedCacheKey {
    Fields(FieldsCacheKey),
    Sids(SidsCacheKey),
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Instance-scoped Classic media seed inputs and thread-safe derivation cache.
pub struct ClassicSeedContext {
    account_material: Option<(Vec<u8>, String, Vec<u8>)>,
    account_fields: Option<(Vec<u8>, Vec<u8>, Vec<u8>)>,
    fallback_seed: Option<Vec<u8>>,
    cache: Mutex<BTreeMap<SeedCacheKey, Vec<u8>>>,
}

impl Default for ClassicSeedContext {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassicSeedContext {
    pub fn new() -> Self {
        Self {
            account_material: None,
            account_fields: None,
            fallback_seed: None,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn with_account_material(
        mut self,
        ic_info_sids: &[u8],
        android_id: &str,
        mid60: &[u8],
    ) -> Result<Self> {
        self.account_material = Some(validate_account_material(
            ic_info_sids,
            android_id,
            mid60,
        )?);
        Ok(self)
    }

    pub fn with_account_fields(
        mut self,
        x16: &[u8],
        context384: &[u8],
        mid60: &[u8],
    ) -> Result<Self> {
        self.account_fields = Some(validate_account_fields(x16, context384, mid60)?);
        Ok(self)
    }

    pub fn with_fallback_seed(mut self, fallback_seed: &[u8]) -> Result<Self> {
        let raw = fallback_seed.to_vec();
        if raw.len() != 384 && raw.len() != 512 {
            return Err(Error::new(format!(
                "fallback_seed must be 384 bytes, got {}",
                raw.len()
            )));
        }
        self.fallback_seed = Some(raw[..384].to_vec());
        Ok(self)
    }

    /// Whether dynamic account material or h3 account fields are bound.
    pub fn has_account_material(&self) -> bool {
        self.account_material.is_some() || self.account_fields.is_some()
    }

    /// Whether an instance-scoped fallback media seed is bound.
    pub fn has_fallback_seed(&self) -> bool {
        self.fallback_seed.is_some()
    }

    /// Bind direct `(x16, C384, mid60)` account fields derived from h3.
    pub fn set_account_fields(
        &mut self,
        x16: &[u8],
        context384: &[u8],
        mid60: &[u8],
    ) -> Result<()> {
        self.account_fields = Some(validate_account_fields(x16, context384, mid60)?);
        Ok(())
    }

    /// Decrypt `subkeybag` and bind its h3 record2 fields; return whether full.
    pub fn bind_subkeybag(
        &mut self,
        subkeybag: &[u8],
        sbsync_plain: &[u8],
        dsid: u64,
        mid18: &[u8],
        android_id: &str,
        mid60: &[u8],
    ) -> Result<bool> {
        let result = classic_keybag::decrypt_subkeybag(subkeybag, sbsync_plain, dsid, mid18)?;
        let Some(fields) = classic_keybag::derive_h3_account_fields(&result.h3, android_id)? else {
            return Ok(false);
        };
        self.set_account_fields(&fields.0, &fields.1, mid60)?;
        Ok(true)
    }

    /// Return the 384-byte seed for `sinf2_bytes`, preferring dynamic derivation.
    pub fn resolve_seed(&self, sinf2_bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        if let Some((x16, context384, mid60)) = &self.account_fields {
            let (meta10_raw, meta18_raw) = parse_sinf2_metadata(sinf2_bytes)?;
            let key = SeedCacheKey::Fields(FieldsCacheKey {
                x16: x16.clone(),
                context: context384.clone(),
                mid: mid60.clone(),
                meta10: meta10_raw,
                meta18: meta18_raw,
            });
            if let Some(cached) = self.cache.lock().unwrap().get(&key) {
                return Ok(Some(cached.clone()));
            }
            let seed = derive_seed_for_account_fields(x16, context384, mid60, sinf2_bytes)?;
            self.cache.lock().unwrap().insert(key, seed.clone());
            return Ok(Some(seed));
        }
        if let Some((sids, android_id, mid60)) = &self.account_material {
            let (meta10_raw, meta18_raw) = parse_sinf2_metadata(sinf2_bytes)?;
            let key = SeedCacheKey::Sids(SidsCacheKey {
                sids_sha: sha256(sids),
                android_id: android_id.clone(),
                mid_sha: sha256(mid60),
                meta10: meta10_raw,
                meta18: meta18_raw,
            });
            if let Some(cached) = self.cache.lock().unwrap().get(&key) {
                return Ok(Some(cached.clone()));
            }
            let seed = derive_seed_for_sinf2(sids, android_id, mid60, sinf2_bytes)?;
            self.cache.lock().unwrap().insert(key, seed.clone());
            return Ok(Some(seed));
        }
        Ok(self.fallback_seed.clone())
    }
}

#[derive(Default)]
struct GlobalSeedState {
    account: Option<(Vec<u8>, String, Vec<u8>)>,
    cache: BTreeMap<SidsCacheKey, Vec<u8>>,
}

fn global_seed_state() -> &'static Mutex<GlobalSeedState> {
    static STATE: OnceLock<Mutex<GlobalSeedState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(GlobalSeedState::default()))
}

/// Bind process-level account inputs used when no `ClassicSeedContext` is passed.
pub fn set_account_material(
    ic_info_sids: &[u8],
    android_id: &str,
    mid60: &[u8],
) -> Result<()> {
    let normalized = validate_account_material(ic_info_sids, android_id, mid60)?;
    let mut state = global_seed_state().lock().unwrap();
    state.account = Some(normalized);
    state.cache.clear();
    Ok(())
}

/// Drop any process-level bound account inputs and cached seeds.
pub fn clear_account_material() {
    let mut state = global_seed_state().lock().unwrap();
    state.account = None;
    state.cache.clear();
}

/// Whether process-level account material is currently bound.
pub fn account_material_bound() -> bool {
    global_seed_state().lock().unwrap().account.is_some()
}

/// Return the process-level bound account's seed for `sinf2_bytes`, or `None` if unbound.
pub fn resolve_seed_for_sinf2(sinf2_bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let account = global_seed_state().lock().unwrap().account.clone();
    let Some((sids, android_id, mid60)) = account else {
        return Ok(None);
    };
    let (meta10_raw, meta18_raw) = parse_sinf2_metadata(sinf2_bytes)?;
    let key = SidsCacheKey {
        sids_sha: sha256(&sids),
        android_id: android_id.clone(),
        mid_sha: sha256(&mid60),
        meta10: meta10_raw,
        meta18: meta18_raw,
    };
    {
        let state = global_seed_state().lock().unwrap();
        if let Some(cached) = state.cache.get(&key) {
            return Ok(Some(cached.clone()));
        }
    }
    let seed = derive_seed_for_sinf2(&sids, &android_id, &mid60, sinf2_bytes)?;
    let mut state = global_seed_state().lock().unwrap();
    if state.account == Some((sids, android_id, mid60)) {
        state.cache.insert(key, seed.clone());
    }
    Ok(Some(seed))
}
