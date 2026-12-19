//! ISO BMFF box parsing, `cbcs` sample decryption, and protection stripping.
//!
//! Rust port of the decryption path in hiro/media.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;

use crate::aescrypto::aes128_cbc_decrypt_nopad;
use crate::error::{Error, Result};

const BLOCK: usize = 16;

/// Byte-range descriptor for a parsed ISO BMFF box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BmffBox {
    pub kind: [u8; 4],
    pub start: usize,
    pub size: usize,
    pub header_size: usize,
}

impl BmffBox {
    pub fn payload_start(&self) -> usize {
        self.start + self.header_size
    }

    pub fn end(&self) -> usize {
        self.start + self.size
    }
}

/// Yield consecutive box headers in `data[start..end]`.
pub fn iter_boxes(data: &[u8], start: usize, end: usize) -> Result<Vec<BmffBox>> {
    let mut boxes = Vec::new();
    let mut offset = start;
    while offset + 8 <= end {
        let raw_size = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[offset + 4..offset + 8].try_into().unwrap();
        let mut size = raw_size;
        let header: usize = 8;
        let header = if size == 1 {
            if offset + 16 > end {
                return Ok(boxes);
            }
            let large = u64::from_be_bytes(data[offset + 8..offset + 16].try_into().unwrap());
            size = large;
            16
        } else if size == 0 {
            size = (end - offset) as u64;
            header
        } else {
            header
        };
        let avail = (end - offset) as u64;
        if size < header as u64 || size > avail {
            return Err(Error::new(format!(
                "malformed box {}: offset={offset} size={size}",
                String::from_utf8_lossy(&kind)
            )));
        }
        let size = size as usize;
        boxes.push(BmffBox {
            kind,
            start: offset,
            size,
            header_size: header,
        });
        offset += size;
    }
    Ok(boxes)
}

/// Return `(payload_start, end)` spans for all boxes matching a nested `path`.
pub fn find_path(data: &[u8], path: &[[u8; 4]]) -> Result<Vec<(usize, usize)>> {
    let mut current = vec![(0usize, data.len())];
    for name in path {
        let mut found = Vec::new();
        for &(start, end) in &current {
            for b in iter_boxes(data, start, end)? {
                if b.kind == *name {
                    found.push((b.payload_start(), b.end()));
                }
            }
        }
        current = found;
        if current.is_empty() {
            return Ok(Vec::new());
        }
    }
    Ok(current)
}

pub(crate) fn boxes_fill_exactly(data: &[u8], start: usize, end: usize) -> bool {
    if start + 8 > end {
        return false;
    }
    let mut offset = start;
    let mut count = 0usize;
    while offset + 8 <= end {
        let mut size = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as u64;
        let header: usize = 8;
        let header = if size == 1 {
            if offset + 16 > end {
                return false;
            }
            size = u64::from_be_bytes(data[offset + 8..offset + 16].try_into().unwrap());
            16
        } else if size == 0 {
            return false;
        } else {
            header
        };
        if size < header as u64 || size > (end - offset) as u64 {
            return false;
        }
        let box_type = &data[offset + 4..offset + 8];
        if !box_type.iter().all(|&byte| (0x20..=0x7E).contains(&byte)) {
            return false;
        }
        count += 1;
        offset += size as usize;
    }
    offset == end && count > 0
}

pub fn sample_entry_child_start(data: &[u8], box_type: &[u8; 4], payload: usize, end: usize) -> usize {
    let visual = box_type == b"encv" || box_type == b"avc1";
    let candidates: &[usize] = if visual { &[78, 8] } else { &[28, 44, 64, 8] };
    for &skip in candidates {
        let pos = payload + skip;
        if pos + 8 > end {
            continue;
        }
        if boxes_fill_exactly(data, pos, end) {
            return pos;
        }
    }
    let lo = payload + 8;
    let hi = end.saturating_sub(7);
    for pos in lo..hi {
        if boxes_fill_exactly(data, pos, end) {
            return pos;
        }
    }
    payload + if visual { 78 } else { 28 }
}

/// Decoded `tenc` (track encryption) box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tenc {
    pub version: u8,
    pub is_protected: bool,
    pub iv_size: u8,
    pub kid: [u8; 16],
    pub crypt_byte_block: u8,
    pub skip_byte_block: u8,
    pub constant_iv: Vec<u8>,
}

impl Default for Tenc {
    fn default() -> Self {
        Self {
            version: 0,
            is_protected: true,
            iv_size: 16,
            kid: [0u8; 16],
            crypt_byte_block: 0,
            skip_byte_block: 0,
            constant_iv: Vec::new(),
        }
    }
}

fn decode_tenc_payload(payload: &[u8]) -> Result<Tenc> {
    if payload.len() < 24 {
        return Err(Error::new("tenc box too short"));
    }
    let version = payload[0];
    let pattern = if version > 0 { payload[5] } else { 0 };
    let is_protected = payload[6] != 0;
    let iv_size = payload[7];
    let kid: [u8; 16] = payload[8..24].try_into().unwrap();
    let mut constant_iv = Vec::new();
    if is_protected && iv_size == 0 && payload.len() > 24 {
        let const_len = payload[24] as usize;
        if payload.len() < 25 + const_len {
            return Err(Error::new("tenc constant IV truncated"));
        }
        constant_iv = payload[25..25 + const_len].to_vec();
    }
    Ok(Tenc {
        version,
        is_protected,
        iv_size,
        kid,
        crypt_byte_block: (pattern >> 4) & 0x0F,
        skip_byte_block: pattern & 0x0F,
        constant_iv,
    })
}

/// Return a 1-based `sample_description_index -> tenc` mapping for protected entries.
pub fn parse_tenc_entries(data: &[u8]) -> Result<BTreeMap<u32, Tenc>> {
    let entries = find_path(
        data,
        &[*b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl", *b"stsd"],
    )?;
    let Some(&(start, end)) = entries.first() else {
        return Err(Error::new("no stsd found"));
    };
    let sample_entries = iter_boxes(data, start + 8, end)?;
    let mut found = BTreeMap::new();
    for (index, entry) in sample_entries.iter().enumerate() {
        let child_start = sample_entry_child_start(data, &entry.kind, entry.payload_start(), entry.end());
        for sinf in iter_boxes(data, child_start, entry.end())? {
            if sinf.kind != *b"sinf" {
                continue;
            }
            for child in iter_boxes(data, sinf.payload_start(), sinf.end())? {
                if child.kind != *b"schi" {
                    continue;
                }
                for tenc in iter_boxes(data, child.payload_start(), child.end())? {
                    if tenc.kind == *b"tenc" {
                        found.insert(
                            index as u32 + 1,
                            decode_tenc_payload(&data[tenc.payload_start()..tenc.end()])?,
                        );
                    }
                }
            }
        }
    }
    Ok(found)
}

/// Return the first track encryption (`tenc`) box under `moov/.../stsd`.
pub fn parse_tenc(data: &[u8]) -> Result<Tenc> {
    let found = parse_tenc_entries(data)?;
    found
        .into_iter()
        .next()
        .map(|(_, tenc)| tenc)
        .ok_or_else(|| Error::new("no tenc box under stsd"))
}

fn cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    aes128_cbc_decrypt_nopad(key, iv, data)
}

/// Decrypt one media sample using ISO/IEC 23001-7 `cbcs` subsample and pattern rules.
pub fn decrypt_subsamples(
    sample: &[u8],
    iv: &[u8],
    key: &[u8],
    subsamples: &[(u32, u32)],
    crypt_blocks: u8,
    skip_blocks: u8,
) -> Result<Vec<u8>> {
    if iv.len() != 8 && iv.len() != 16 {
        return Err(Error::new(format!("sample IV must be 8 or 16 bytes, got {}", iv.len())));
    }
    let mut full_iv = [0u8; BLOCK];
    full_iv[..iv.len()].copy_from_slice(iv);
    let full_iv = &full_iv[..];

    let single;
    let subs: &[(u32, u32)] = if subsamples.is_empty() {
        single = [(0u32, u32::try_from(sample.len()).map_err(|_| Error::new("sample too large"))?)];
        &single
    } else {
        subsamples
    };

    if crypt_blocks == 0 && skip_blocks == 0 && subs.len() > 1 {
        let mut encrypted = Vec::new();
        let mut positions: Vec<(usize, usize)> = Vec::with_capacity(subs.len());
        let mut cursor = 0usize;
        for &(clear_bytes, encrypted_bytes) in subs {
            cursor += clear_bytes as usize;
            let start = cursor;
            let size = encrypted_bytes as usize;
            cursor += size;
            if cursor > sample.len() {
                return Err(Error::new(format!(
                    "subsample range exceeds sample: offset={cursor} length={}",
                    sample.len()
                )));
            }
            encrypted.extend_from_slice(&sample[start..cursor]);
            positions.push((start, size));
        }
        let aligned = encrypted.len() / BLOCK * BLOCK;
        if aligned > 0 {
            let decrypted = cbc_decrypt(key, full_iv, &encrypted[..aligned])?;
            encrypted[..aligned].copy_from_slice(&decrypted);
        }
        let mut out = sample.to_vec();
        let mut offset = 0usize;
        for (start, size) in positions {
            out[start..start + size].copy_from_slice(&encrypted[offset..offset + size]);
            offset += size;
        }
        return Ok(out);
    }

    let mut out = Vec::new();
    let mut cursor = 0usize;
    for &(clear_bytes, encrypted_bytes) in subs {
        let clear_end = (cursor + clear_bytes as usize).min(sample.len());
        if cursor < sample.len() {
            out.extend_from_slice(&sample[cursor..clear_end.max(cursor)]);
        }
        cursor += clear_bytes as usize;
        let region_end = (cursor + encrypted_bytes as usize).min(sample.len());
        let region = if cursor < sample.len() {
            &sample[cursor..region_end.max(cursor)]
        } else {
            &[][..]
        };
        cursor += encrypted_bytes as usize;
        out.extend_from_slice(&decrypt_region(region, full_iv, key, crypt_blocks, skip_blocks)?);
    }
    if cursor < sample.len() {
        out.extend_from_slice(&sample[cursor..]);
    }
    Ok(out)
}

fn decrypt_region(
    region: &[u8],
    iv: &[u8],
    key: &[u8],
    crypt_blocks: u8,
    skip_blocks: u8,
) -> Result<Vec<u8>> {
    if crypt_blocks == 0 || skip_blocks == 0 {
        let aligned = region.len() / BLOCK * BLOCK;
        if aligned == 0 {
            return Ok(region.to_vec());
        }
        let mut out = cbc_decrypt(key, iv, &region[..aligned])?;
        out.extend_from_slice(&region[aligned..]);
        return Ok(out);
    }
    let mut out = Vec::new();
    let mut index = 0usize;
    let mut chain_iv = iv.to_vec();
    let pattern = crypt_blocks as usize * BLOCK + skip_blocks as usize * BLOCK;
    while index < region.len() {
        let crypt_end = (index + crypt_blocks as usize * BLOCK).min(region.len());
        let crypted = &region[index..crypt_end];
        let aligned = crypted.len() / BLOCK * BLOCK;
        if aligned > 0 {
            out.extend_from_slice(&cbc_decrypt(key, &chain_iv, &crypted[..aligned])?);
            chain_iv = crypted[aligned - BLOCK..aligned].to_vec();
        }
        out.extend_from_slice(&crypted[aligned..]);
        let skip_end = (index + pattern).min(region.len());
        out.extend_from_slice(&region[crypt_end..skip_end]);
        index += pattern;
    }
    Ok(out)
}

fn be32_at(data: &[u8], pos: usize) -> Result<u32> {
    data.get(pos..pos + 4)
        .map(|s| u32::from_be_bytes(s.try_into().unwrap()))
        .ok_or_else(|| Error::new("truncated box payload"))
}

fn parse_tfhd(moof: &[u8], tfhd: &BmffBox) -> Result<(u32, u32)> {
    let payload = &moof[tfhd.payload_start()..tfhd.end()];
    if payload.len() < 8 {
        return Err(Error::new("tfhd box too short"));
    }
    let flags = ((payload[1] as u32) << 16) | ((payload[2] as u32) << 8) | payload[3] as u32;
    let mut pos = 8usize;
    let mut sample_desc_index = 1u32;
    let mut default_sample_size = 0u32;
    if flags & 0x000001 != 0 {
        pos += 8;
    }
    if flags & 0x000002 != 0 {
        sample_desc_index = be32_at(payload, pos)?;
        pos += 4;
    }
    if flags & 0x000008 != 0 {
        pos += 4;
    }
    if flags & 0x000010 != 0 {
        default_sample_size = be32_at(payload, pos)?;
        pos += 4;
    }
    let _ = pos;
    Ok((sample_desc_index, default_sample_size))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SencEntry {
    pub iv: Vec<u8>,
    pub subsamples: Vec<(u32, u32)>,
}

fn senc_ivs(moof: &[u8], senc: &BmffBox, iv_size: usize) -> Result<Vec<SencEntry>> {
    let payload = &moof[senc.payload_start()..senc.end()];
    if payload.len() < 8 {
        return Ok(Vec::new());
    }
    let flags = ((payload[1] as u32) << 16) | ((payload[2] as u32) << 8) | payload[3] as u32;
    let count = be32_at(payload, 4)? as usize;
    let mut position = 8usize;
    let mut entries = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let iv = if iv_size > 0 {
            let end = position + iv_size;
            if end > payload.len() {
                return Err(Error::new("senc iv truncated"));
            }
            let iv = payload[position..end].to_vec();
            position = end;
            iv
        } else {
            Vec::new()
        };
        let mut subsamples = Vec::new();
        if flags & 0x000002 != 0 {
            let subs = payload
                .get(position..position + 2)
                .map(|s| u16::from_be_bytes(s.try_into().unwrap()) as usize)
                .ok_or_else(|| Error::new("senc subsample count truncated"))?;
            position += 2;
            for _ in 0..subs {
                let clear = payload
                    .get(position..position + 2)
                    .map(|s| u16::from_be_bytes(s.try_into().unwrap()) as u32)
                    .ok_or_else(|| Error::new("senc subsample truncated"))?;
                let encrypted = be32_at(payload, position + 2)?;
                position += 6;
                subsamples.push((clear, encrypted));
            }
        }
        entries.push(SencEntry { iv, subsamples });
    }
    Ok(entries)
}

/// Which `tenc` to use for decryption: a single entry or a 1-based index map.
pub enum TencLookup<'a> {
    Single(&'a Tenc),
    ByIndex(&'a BTreeMap<u32, Tenc>),
}

/// Decrypt all samples in an `mdat` payload using `moof` metadata and `tenc` settings.
pub fn decrypt_fragment(
    moof: &[u8],
    mdat: &[u8],
    key: &[u8],
    tenc: TencLookup<'_>,
    iv: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let traf = find_path(moof, &[*b"moof", *b"traf"])?;
    if traf.is_empty() {
        return Err(Error::new("moof has no traf"));
    }
    let mut out = mdat.to_vec();
    for (start, end) in traf {
        let children = iter_boxes(moof, start, end)?;
        let truns: Vec<&BmffBox> = children.iter().filter(|b| b.kind == *b"trun").collect();
        let sencs: Vec<&BmffBox> = children.iter().filter(|b| b.kind == *b"senc").collect();
        let tfhds: Vec<&BmffBox> = children.iter().filter(|b| b.kind == *b"tfhd").collect();
        if truns.is_empty() {
            continue;
        }
        let (sample_desc_index, default_sample_size) = match tfhds.first() {
            Some(tfhd) => parse_tfhd(moof, tfhd)?,
            None => (1, 0),
        };
        let active_tenc: &Tenc = match &tenc {
            TencLookup::Single(t) => t,
            TencLookup::ByIndex(map) => map
                .get(&sample_desc_index)
                .or_else(|| map.values().next())
                .ok_or_else(|| Error::new("no tenc entry for sample description"))?,
        };
        let iv_size = active_tenc.iv_size as usize;
        let default_iv: Vec<u8> = if let Some(v) = iv.filter(|v| !v.is_empty()) {
            v.to_vec()
        } else if !active_tenc.constant_iv.is_empty() {
            active_tenc.constant_iv.clone()
        } else {
            vec![0u8; if iv_size == 0 { 16 } else { iv_size }]
        };
        let ivs = match sencs.first() {
            Some(senc) => senc_ivs(moof, senc, iv_size)?,
            None => Vec::new(),
        };
        let mut sample_index = 0usize;
        let mut cursor: Option<usize> = None;
        for trun in truns {
            let payload = &moof[trun.payload_start()..trun.end()];
            if payload.len() < 8 {
                return Err(Error::new("trun box too short"));
            }
            let flags = ((payload[1] as u32) << 16) | ((payload[2] as u32) << 8) | payload[3] as u32;
            let count = be32_at(payload, 4)?;
            let mut offset = 0i64;
            let mut position = 8usize;
            if flags & 0x000001 != 0 {
                let raw = be32_at(payload, position)?;
                offset = raw as i32 as i64;
                position += 4;
            }
            if flags & 0x000004 != 0 {
                position += 4;
            }
            if flags & 0x000001 != 0 || cursor.is_none() {
                let relative = offset - (moof.len() as i64 + 8);
                if relative < 0 {
                    return Err(Error::new("trun data offset points outside the mdat payload"));
                }
                cursor = Some(relative as usize);
            }
            let mut pos_in_mdat = cursor.unwrap();
            for _ in 0..count {
                if flags & 0x000100 != 0 {
                    position += 4;
                }
                let size = if flags & 0x000200 != 0 {
                    let s = be32_at(payload, position)? as usize;
                    position += 4;
                    s
                } else if default_sample_size > 0 {
                    default_sample_size as usize
                } else {
                    return Err(Error::new("trun without per-sample sizes is unsupported"));
                };
                if flags & 0x000400 != 0 {
                    position += 4;
                }
                if flags & 0x000800 != 0 {
                    position += 4;
                }
                let sample_end = pos_in_mdat
                    .checked_add(size)
                    .filter(|&e| e <= out.len())
                    .ok_or_else(|| Error::new("trun sample extends past mdat payload"))?;
                let (sample_iv, subsamples): (&[u8], &[(u32, u32)]) = match ivs.get(sample_index) {
                    Some(entry) => {
                        let iv_ref: &[u8] = if entry.iv.is_empty() { &default_iv } else { &entry.iv };
                        (iv_ref, &entry.subsamples)
                    }
                    None => (&default_iv, &[][..]),
                };
                let decrypted = decrypt_subsamples(
                    &out[pos_in_mdat..sample_end],
                    sample_iv,
                    key,
                    subsamples,
                    active_tenc.crypt_byte_block,
                    active_tenc.skip_byte_block,
                )?;
                out[pos_in_mdat..sample_end].copy_from_slice(&decrypted);
                pos_in_mdat = sample_end;
                sample_index += 1;
            }
            cursor = Some(pos_in_mdat);
        }
    }
    Ok(out)
}

const SAMPLE_ENTRY_ALIAS: [([u8; 4], [u8; 4]); 5] = [
    (*b"enca", *b"mp4a"),
    (*b"encv", *b"avc1"),
    (*b"encs", *b"mp4a"),
    (*b"drms", *b"mp4a"),
    (*b"drmi", *b"avc1"),
];

fn strip_drop(kind: &[u8; 4]) -> bool {
    kind == b"sinf" || kind == b"pssh"
}

fn strip_recursive(kind: &[u8; 4]) -> bool {
    matches!(
        kind,
        b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"edts" | b"dinf" | b"wave"
    )
}

fn is_encryption_sample_group(data: &[u8], b: &BmffBox) -> bool {
    if b.kind != *b"sbgp" && b.kind != *b"sgpd" {
        return false;
    }
    if b.end() - b.payload_start() < 8 {
        return false;
    }
    let group = &data[b.payload_start() + 4..b.payload_start() + 8];
    group == b"seig" || group == b"seam"
}

fn pack_box(kind: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    if kind.len() != 4 {
        return Err(Error::new("box type must be 4 bytes"));
    }
    let total = 8u64 + payload.len() as u64;
    let mut out = Vec::new();
    if total <= 0xFFFF_FFFF {
        out.extend_from_slice(&(total as u32).to_be_bytes());
        out.extend_from_slice(kind);
    } else {
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(&(16u64 + payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    Ok(out)
}

fn frma(data: &[u8], start: usize, end: usize) -> Result<Vec<u8>> {
    for b in iter_boxes(data, start, end)? {
        if b.kind != *b"sinf" {
            continue;
        }
        for child in iter_boxes(data, b.payload_start(), b.end())? {
            if child.kind != *b"frma" {
                continue;
            }
            let payload = &data[child.payload_start()..child.end()];
            if payload.len() >= 4 {
                let trimmed: &[u8] = {
                    let mut s = payload;
                    while let [first, rest @ ..] = s {
                        if first.is_ascii_whitespace() {
                            s = rest;
                        } else {
                            break;
                        }
                    }
                    while let [rest @ .., last] = s {
                        if last.is_ascii_whitespace() {
                            s = rest;
                        } else {
                            break;
                        }
                    }
                    s
                };
                return Ok(trimmed.to_vec());
            }
        }
    }
    Ok(Vec::new())
}

/// Rewrite encrypted sample entries and strip `sinf`/`pssh`/encryption sample groups.
pub fn strip_protection(init: &[u8]) -> Result<Vec<u8>> {
    strip_boxes(init, 0, init.len())
}

fn strip_boxes(data: &[u8], start: usize, end: usize) -> Result<Vec<u8>> {
    let mut parts = Vec::new();
    let mut offset = start;
    while offset + 8 <= end {
        let mut size = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as u64;
        let header: usize = 8;
        let header = if size == 1 {
            if offset + 16 > end {
                parts.extend_from_slice(&data[offset..end]);
                break;
            }
            size = u64::from_be_bytes(data[offset + 8..offset + 16].try_into().unwrap());
            16
        } else if size == 0 {
            size = (end - offset) as u64;
            header
        } else {
            header
        };
        if size < header as u64 || size > (end - offset) as u64 {
            parts.extend_from_slice(&data[offset..end]);
            break;
        }
        let box_end = offset + size as usize;
        let kind: [u8; 4] = data[offset + 4..offset + 8].try_into().unwrap();
        let payload = offset + header;
        let b = BmffBox {
            kind,
            start: offset,
            size: size as usize,
            header_size: header,
        };
        if strip_drop(&kind) || is_encryption_sample_group(data, &b) {
            offset = box_end;
            continue;
        }
        if let Some((_, alias)) = SAMPLE_ENTRY_ALIAS.iter().find(|(k, _)| *k == kind) {
            let child_start = sample_entry_child_start(data, &kind, payload, box_end);
            let original = frma(data, child_start, box_end)?;
            let name: &[u8] = if original.is_empty() { alias } else { &original[..original.len().min(4)] };
            let fixed_header = &data[payload..child_start];
            let children = strip_boxes(data, child_start, box_end)?;
            let mut body = Vec::with_capacity(fixed_header.len() + children.len());
            body.extend_from_slice(fixed_header);
            body.extend_from_slice(&children);
            parts.extend_from_slice(&pack_box(name, &body)?);
        } else if kind == *b"stsd" && payload + 8 <= box_end {
            let prefix = &data[payload..payload + 8];
            let children = strip_boxes(data, payload + 8, box_end)?;
            let mut body = Vec::with_capacity(prefix.len() + children.len());
            body.extend_from_slice(prefix);
            body.extend_from_slice(&children);
            parts.extend_from_slice(&pack_box(&kind, &body)?);
        } else if strip_recursive(&kind) {
            let children = strip_boxes(data, payload, box_end)?;
            parts.extend_from_slice(&pack_box(&kind, &children)?);
        } else {
            parts.extend_from_slice(&data[offset..box_end]);
        }
        offset = box_end;
    }
    Ok(parts)
}

/// Extract all sequential `(moof_bytes, mdat_payload_offset, mdat_bytes)` pairs.
pub fn parse_segment_fragments(segment: &[u8]) -> Result<Vec<(Vec<u8>, usize, Vec<u8>)>> {
    let boxes = iter_boxes(segment, 0, segment.len())?;
    let mut fragments = Vec::new();
    let mut pending_moof: Option<Vec<u8>> = None;
    for b in boxes {
        if b.kind == *b"moof" {
            pending_moof = Some(segment[b.start..b.end()].to_vec());
        } else if b.kind == *b"mdat" {
            if let Some(moof) = pending_moof.take() {
                let mdat = segment[b.payload_start()..b.end()].to_vec();
                fragments.push((moof, b.payload_start(), mdat));
            }
        }
    }
    if fragments.is_empty() {
        return Err(Error::new("segment needs both moof and mdat"));
    }
    Ok(fragments)
}

/// Extract the last `(moof_bytes, mdat_payload_offset, mdat_bytes)` from one fMP4 segment.
pub fn parse_segment(segment: &[u8]) -> Result<(Vec<u8>, usize, Vec<u8>)> {
    parse_segment_fragments(segment)?
        .pop()
        .ok_or_else(|| Error::new("segment needs both moof and mdat"))
}

/// Decrypt all `(moof, mdat)` fragments in one fMP4 media segment.
pub fn decrypt_segment(
    segment: &[u8],
    key: &[u8],
    tenc: TencLookup<'_>,
    iv: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let fragments = parse_segment_fragments(segment)?;
    let mut out = segment.to_vec();
    for (moof, offset, mdat) in fragments {
        let plain = match &tenc {
            TencLookup::Single(t) => decrypt_fragment(&moof, &mdat, key, TencLookup::Single(t), iv)?,
            TencLookup::ByIndex(map) => {
                decrypt_fragment(&moof, &mdat, key, TencLookup::ByIndex(map), iv)?
            }
        };
        out[offset..offset + mdat.len()].copy_from_slice(&plain);
    }
    Ok(out)
}
