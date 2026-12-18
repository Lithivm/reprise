//! Dispatch verification metadata, chunk hash checks, and MP4 artifact inspection.
//!
//! Port of hiro/live.py verification helpers (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value};

use reprise_crypto::media::{
    find_path, iter_boxes, sample_entry_child_start, BmffBox,
};

use crate::{Error, Result};

const CHUNK_DEFAULT_SOURCE: &str = "none";

/// Declared chunk metadata extracted from a dispatch document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunksInfo {
    pub chunk_size: i64,
    pub hashes: Vec<String>,
    pub hash_count: usize,
    pub source: String,
}

impl Default for ChunksInfo {
    fn default() -> Self {
        Self {
            chunk_size: 0,
            hashes: Vec::new(),
            hash_count: 0,
            source: CHUNK_DEFAULT_SOURCE.to_owned(),
        }
    }
}

impl ChunksInfo {
    fn to_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("chunk_size".to_owned(), Value::from(self.chunk_size));
        data.insert(
            "hashes".to_owned(),
            Value::Array(self.hashes.iter().cloned().map(Value::String).collect()),
        );
        data.insert("hash_count".to_owned(), Value::from(self.hash_count as u64));
        data.insert("source".to_owned(), Value::String(self.source.clone()));
        data
    }
}

/// Declared duration, sample rate, file-size, and chunks metadata from a dispatch document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DispatchVerificationMeta {
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bit_rate: Option<i64>,
    pub audio_traits: Vec<String>,
    pub asset_file_size: Option<i64>,
    pub asset_md5: Option<String>,
    pub chunks: ChunksInfo,
    pub assets_count: usize,
}

impl DispatchVerificationMeta {
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert(
            "duration_ms".to_owned(),
            self.duration_ms.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "sample_rate".to_owned(),
            self.sample_rate.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "bit_rate".to_owned(),
            self.bit_rate.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "audio_traits".to_owned(),
            Value::Array(
                self.audio_traits
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        data.insert(
            "asset_file_size".to_owned(),
            self.asset_file_size.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "asset_md5".to_owned(),
            self.asset_md5
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        data.insert("chunks".to_owned(), Value::Object(self.chunks.to_dict()));
        data.insert(
            "assets_count".to_owned(),
            Value::from(self.assets_count as u64),
        );
        data
    }
}

fn positive_int(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(_)) => None,
        Some(Value::Number(number)) => {
            let int = match number.as_i64() {
                Some(int) => int,
                None => number.as_f64()?.trunc() as i64,
            };
            (int > 0).then_some(int)
        }
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|value| *value > 0),
        _ => None,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn first_truthy<'a>(candidates: &[Option<&'a Value>]) -> Option<&'a Value> {
    candidates
        .iter()
        .find(|candidate| truthy(**candidate))
        .copied()
        .flatten()
}

fn clean_hash_list(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Extract declared duration, sample rate, file-size, and chunks/hashes metadata from dispatch.
pub fn extract_dispatch_verification_meta(document: Option<&Value>) -> DispatchVerificationMeta {
    let mut result = DispatchVerificationMeta::default();
    let Some(document) = document.and_then(Value::as_object) else {
        return result;
    };
    let item: &Map<String, Value> = match document.get("songList") {
        Some(Value::Array(entries)) => match entries.first().and_then(Value::as_object) {
            Some(first) => first,
            None => document,
        },
        _ => document,
    };
    let meta = item.get("metadata").and_then(Value::as_object);
    result.duration_ms = positive_int(first_truthy(&[
        meta.and_then(|m| m.get("duration")),
        meta.and_then(|m| m.get("durationInMillis")),
    ]));
    result.sample_rate = positive_int(meta.and_then(|m| m.get("sampleRate")));
    result.bit_rate = positive_int(first_truthy(&[
        meta.and_then(|m| m.get("bitRate")),
        meta.and_then(|m| m.get("bit-rate")),
    ]));
    if let Some(Value::Array(traits)) = item.get("audioTraits") {
        result.audio_traits = traits
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect();
    }

    let mut chunks_info = ChunksInfo::default();
    match item.get("chunks") {
        Some(Value::Object(item_chunks)) => {
            let raw_hashes = clean_hash_list(item_chunks.get("hashes"));
            let chunk_size = positive_int(item_chunks.get("chunkSize")).unwrap_or(0);
            if chunk_size != 0 || !raw_hashes.is_empty() {
                chunks_info = ChunksInfo {
                    chunk_size,
                    hash_count: raw_hashes.len(),
                    hashes: raw_hashes,
                    source: "item".to_owned(),
                };
            }
        }
        _ => {
            if let Some(Value::Array(_)) = item.get("hashes") {
                let raw_hashes = clean_hash_list(item.get("hashes"));
                if !raw_hashes.is_empty() {
                    chunks_info = ChunksInfo {
                        chunk_size: 0,
                        hash_count: raw_hashes.len(),
                        hashes: raw_hashes,
                        source: "item".to_owned(),
                    };
                }
            }
        }
    }

    let assets: Vec<&Map<String, Value>> = match item.get("assets") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        _ => Vec::new(),
    };
    let mut asset_file_size: Option<i64> = None;
    let mut asset_md5: Option<String> = None;
    for asset in &assets {
        let ameta = asset.get("metadata").and_then(Value::as_object);
        if result.duration_ms.is_none() {
            result.duration_ms = positive_int(first_truthy(&[
                ameta.and_then(|m| m.get("duration")),
                ameta.and_then(|m| m.get("durationInMillis")),
            ]));
        }
        if result.sample_rate.is_none() {
            result.sample_rate = positive_int(ameta.and_then(|m| m.get("sampleRate")));
        }
        if result.bit_rate.is_none() {
            result.bit_rate = positive_int(first_truthy(&[
                ameta.and_then(|m| m.get("bitRate")),
                ameta.and_then(|m| m.get("bit-rate")),
            ]));
        }
        if asset_file_size.is_none() {
            asset_file_size = positive_int(first_truthy(&[
                asset.get("file-size"),
                asset.get("fileSize"),
            ]));
        }
        if asset_md5.is_none() {
            if let Some(Value::String(md5)) = asset.get("md5") {
                if !md5.trim().is_empty() {
                    asset_md5 = Some(md5.trim().to_owned());
                }
            }
        }
        if chunks_info.source == CHUNK_DEFAULT_SOURCE {
            if let Some(Value::Object(achunks)) = asset.get("chunks") {
                let ahashes = clean_hash_list(achunks.get("hashes"));
                let achunk_size = positive_int(achunks.get("chunkSize")).unwrap_or(0);
                if achunk_size != 0 || !ahashes.is_empty() {
                    chunks_info = ChunksInfo {
                        chunk_size: achunk_size,
                        hash_count: ahashes.len(),
                        hashes: ahashes,
                        source: "asset".to_owned(),
                    };
                }
            }
        }
    }
    result.asset_file_size = asset_file_size;
    result.asset_md5 = asset_md5;
    result.chunks = chunks_info;
    result.assets_count = assets.len();
    result
}

/// One chunk hash comparison failure (or EOF/trailing-byte anomaly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkMismatch {
    pub chunk: usize,
    pub expected: Option<String>,
    pub actual: Option<String>,
    pub reason: Option<String>,
}

impl ChunkMismatch {
    pub fn to_value(&self) -> Value {
        let mut data = Map::new();
        data.insert("chunk".to_owned(), Value::from(self.chunk as u64));
        if let Some(expected) = &self.expected {
            data.insert("expected".to_owned(), Value::String(expected.clone()));
        }
        if let Some(actual) = &self.actual {
            data.insert("actual".to_owned(), Value::String(actual.clone()));
        }
        if let Some(reason) = &self.reason {
            data.insert("reason".to_owned(), Value::String(reason.clone()));
        }
        Value::Object(data)
    }
}

/// Result of chunked MD5 verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkHashReport {
    pub applicable: bool,
    pub ok: bool,
    pub checked_chunks: usize,
    pub mismatches: Vec<ChunkMismatch>,
    pub reason: Option<String>,
}

impl ChunkHashReport {
    pub fn to_value(&self) -> Value {
        let mut data = Map::new();
        data.insert("applicable".to_owned(), Value::Bool(self.applicable));
        data.insert("ok".to_owned(), Value::Bool(self.ok));
        data.insert(
            "checked_chunks".to_owned(),
            Value::from(self.checked_chunks as u64),
        );
        data.insert(
            "mismatches".to_owned(),
            Value::Array(self.mismatches.iter().map(ChunkMismatch::to_value).collect()),
        );
        data.insert(
            "reason".to_owned(),
            self.reason
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        Value::Object(data)
    }
}

fn is_md5_hex(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn md5_hex(data: &[u8]) -> String {
    reprise_crypto::md5::md5(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Verify chunked MD5 hashes when `chunk_size > 0` and all hashes are 32-hex MD5 digests.
pub fn verify_chunk_hashes(
    path: &Path,
    chunk_size: i64,
    hashes: &[String],
) -> Result<ChunkHashReport> {
    let clean_hashes: Vec<String> = hashes
        .iter()
        .filter(|hash| !hash.trim().is_empty())
        .map(|hash| hash.trim().to_lowercase())
        .collect();
    if chunk_size <= 0 || clean_hashes.is_empty() {
        return Ok(ChunkHashReport {
            applicable: false,
            ok: true,
            checked_chunks: 0,
            mismatches: Vec::new(),
            reason: Some("empty chunks/hashes metadata".to_owned()),
        });
    }
    if !clean_hashes.iter().all(|hash| is_md5_hex(hash)) {
        return Ok(ChunkHashReport {
            applicable: false,
            ok: true,
            checked_chunks: 0,
            mismatches: Vec::new(),
            reason: Some("unsupported hash format (expected 32-char hex MD5)".to_owned()),
        });
    }
    let mut mismatches: Vec<ChunkMismatch> = Vec::new();
    let mut checked = 0usize;
    let mut file = File::open(path).map_err(|error| Error::new(error.to_string()))?;
    let chunk_size = chunk_size as usize;
    let mut buffer = vec![0u8; chunk_size];
    for (index, expected) in clean_hashes.iter().enumerate() {
        let mut read_total = 0usize;
        while read_total < chunk_size {
            let count = file
                .read(&mut buffer[read_total..])
                .map_err(|error| Error::new(error.to_string()))?;
            if count == 0 {
                break;
            }
            read_total += count;
        }
        if read_total == 0 {
            mismatches.push(ChunkMismatch {
                chunk: index,
                expected: None,
                actual: None,
                reason: Some("unexpected EOF".to_owned()),
            });
            break;
        }
        let actual = md5_hex(&buffer[..read_total]);
        checked += 1;
        if actual != *expected {
            mismatches.push(ChunkMismatch {
                chunk: index,
                expected: Some(expected.clone()),
                actual: Some(actual),
                reason: None,
            });
        }
    }
    let mut trailing = [0u8; 1];
    let count = file
        .read(&mut trailing)
        .map_err(|error| Error::new(error.to_string()))?;
    if count > 0 {
        mismatches.push(ChunkMismatch {
            chunk: clean_hashes.len(),
            expected: None,
            actual: None,
            reason: Some("trailing bytes after last declared chunk".to_owned()),
        });
    }
    let ok = mismatches.is_empty();
    Ok(ChunkHashReport {
        applicable: true,
        ok,
        checked_chunks: checked,
        reason: if ok {
            None
        } else {
            Some(format!("{} chunk hash mismatch(es)", mismatches.len()))
        },
        mismatches,
    })
}

fn be_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes(data[offset..offset + 2].try_into().unwrap())
}

fn be_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn be_u64(data: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn be_u24(data: &[u8], offset: usize) -> u32 {
    ((data[offset] as u32) << 16) | ((data[offset + 1] as u32) << 8) | data[offset + 2] as u32
}

fn parse_mvhd_duration(payload: &[u8]) -> (u64, u64) {
    if payload.len() < 20 {
        return (0, 0);
    }
    let version = payload[0];
    if version == 0 {
        let timescale = be_u32(payload, 12) as u64;
        let mut duration = be_u32(payload, 16) as u64;
        if duration == 0xFFFF_FFFF {
            duration = 0;
        }
        return (timescale, duration);
    }
    if version == 1 && payload.len() >= 32 {
        let timescale = be_u32(payload, 20) as u64;
        let mut duration = be_u64(payload, 24);
        if duration == u64::MAX {
            duration = 0;
        }
        return (timescale, duration);
    }
    (0, 0)
}

fn parse_sidx_duration(payload: &[u8]) -> (u64, u64) {
    if payload.len() < 24 {
        return (0, 0);
    }
    let version = payload[0];
    let timescale = be_u32(payload, 8) as u64;
    let offset = if version == 0 { 20 } else { 28 };
    if offset + 4 > payload.len() {
        return (timescale, 0);
    }
    let ref_count = be_u16(payload, offset + 2) as usize;
    let mut pos = offset + 4;
    let mut total = 0u64;
    for _ in 0..ref_count {
        if pos + 12 > payload.len() {
            break;
        }
        total += be_u32(payload, pos + 4) as u64;
        pos += 12;
    }
    (timescale, total)
}

fn parse_moof_duration(
    moof_bytes: &[u8],
    trex_defaults: &BTreeMap<u32, u32>,
    audio_track_id: Option<u32>,
) -> u64 {
    let mut total = 0u64;
    let Ok(traf_boxes) = iter_boxes(moof_bytes, 8, moof_bytes.len()) else {
        return 0;
    };
    for traf_box in traf_boxes {
        if traf_box.kind != *b"traf" {
            continue;
        }
        let mut track_id: Option<u32> = None;
        let mut default_sample_dur = 0u32;
        let mut trun_payloads: Vec<&[u8]> = Vec::new();
        let children = iter_boxes(moof_bytes, traf_box.payload_start(), traf_box.end())
            .unwrap_or_default();
        for child in children {
            if child.kind == *b"tfhd" {
                let payload = &moof_bytes[child.payload_start()..child.end()];
                if payload.len() >= 8 {
                    let flags = be_u24(payload, 1);
                    track_id = Some(be_u32(payload, 4));
                    let mut off = 8usize;
                    if flags & 0x000001 != 0 {
                        off += 8;
                    }
                    if flags & 0x000002 != 0 {
                        off += 4;
                    }
                    if flags & 0x000008 != 0 && off + 4 <= payload.len() {
                        default_sample_dur = be_u32(payload, off);
                    }
                }
            } else if child.kind == *b"trun" {
                trun_payloads.push(&moof_bytes[child.payload_start()..child.end()]);
            }
        }
        if let (Some(audio), Some(track)) = (audio_track_id, track_id) {
            if track != audio {
                continue;
            }
        }
        if default_sample_dur == 0 {
            if let Some(track) = track_id {
                default_sample_dur = trex_defaults.get(&track).copied().unwrap_or(0);
            }
        }
        for payload in trun_payloads {
            if payload.len() < 8 {
                continue;
            }
            let flags = be_u24(payload, 1);
            let sample_count = be_u32(payload, 4);
            let mut off = 8usize;
            if flags & 0x000001 != 0 {
                off += 4;
            }
            if flags & 0x000004 != 0 {
                off += 4;
            }
            let has_dur = flags & 0x000100 != 0;
            let has_size = flags & 0x000200 != 0;
            let has_flags = flags & 0x000400 != 0;
            let has_cto = flags & 0x000800 != 0;
            if has_dur {
                let stride = 4
                    * (has_dur as usize
                        + has_size as usize
                        + has_flags as usize
                        + has_cto as usize);
                for _ in 0..sample_count {
                    if off + 4 > payload.len() {
                        break;
                    }
                    total += be_u32(payload, off) as u64;
                    off += stride;
                }
            } else if default_sample_dur > 0 {
                total += sample_count as u64 * default_sample_dur as u64;
            }
        }
    }
    total
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| *byte as char).collect()
}

fn py_round(value: f64) -> i64 {
    let floored = value.floor();
    let fraction = value - floored;
    if fraction == 0.5 {
        let floor_int = floored as i64;
        if floor_int % 2 == 0 {
            floor_int
        } else {
            floor_int + 1
        }
    } else {
        value.round() as i64
    }
}

/// Stream-inspected MP4/M4A/fMP4 artifact properties.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtifactInspection {
    pub bytes: u64,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub codec: Option<String>,
    pub moof_count: usize,
    pub boxes: Vec<String>,
}

impl ArtifactInspection {
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("bytes".to_owned(), Value::from(self.bytes));
        data.insert(
            "duration_ms".to_owned(),
            self.duration_ms.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "sample_rate".to_owned(),
            self.sample_rate.map(Value::from).unwrap_or(Value::Null),
        );
        data.insert(
            "codec".to_owned(),
            self.codec
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        data.insert(
            "moof_count".to_owned(),
            Value::from(self.moof_count as u64),
        );
        data.insert(
            "boxes".to_owned(),
            Value::Array(
                self.boxes
                    .iter()
                    .take(16)
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        data
    }
}

struct InspectState<'a> {
    file: &'a mut File,
    file_size: u64,
    box_types: Vec<String>,
    mvhd_ts: u64,
    mvhd_dur: u64,
    mehd_dur: u64,
    mdhd_ts: u64,
    mdhd_dur: u64,
    audio_track_id: Option<u32>,
    trex_defaults: BTreeMap<u32, u32>,
    stsd_sample_rate: Option<i64>,
    alac_sample_rate: Option<i64>,
    codec: Option<String>,
    sidx_ts: u64,
    sidx_dur: u64,
    moof_dur: u64,
    moof_count: usize,
}

impl InspectState<'_> {
    fn run(&mut self) -> std::result::Result<(), ()> {
        let mut offset: u64 = 0;
        while offset + 8 <= self.file_size {
            self.file.seek(SeekFrom::Start(offset)).map_err(|_| ())?;
            let mut header = [0u8; 8];
            if self.file.read(&mut header).map_err(|_| ())? < 8 {
                break;
            }
            let mut size = be_u32(&header, 0) as u64;
            let box_type = latin1(&header[4..8]);
            let mut header_len = 8u64;
            if size == 1 {
                let mut ext = [0u8; 8];
                if self.file.read(&mut ext).map_err(|_| ())? < 8 {
                    break;
                }
                size = be_u64(&ext, 0);
                header_len = 16;
            } else if size == 0 {
                size = self.file_size - offset;
            }
            if size < header_len || offset + size > self.file_size {
                break;
            }
            self.box_types.push(box_type.clone());
            if box_type == "moov" && size <= 64 * 1024 * 1024 {
                self.inspect_moov(offset, size)?;
            } else if box_type == "sidx" && size <= 4 * 1024 * 1024 {
                self.file
                    .seek(SeekFrom::Start(offset + header_len))
                    .map_err(|_| ())?;
                let mut payload = vec![0u8; (size - header_len) as usize];
                self.file.read_exact(&mut payload).map_err(|_| ())?;
                let (ts, dur) = parse_sidx_duration(&payload);
                if ts > 0 && dur > 0 {
                    self.sidx_ts = ts;
                    self.sidx_dur += dur;
                }
            } else if box_type == "moof" && size <= 16 * 1024 * 1024 {
                self.file.seek(SeekFrom::Start(offset)).map_err(|_| ())?;
                let mut moof_bytes = vec![0u8; size as usize];
                self.file.read_exact(&mut moof_bytes).map_err(|_| ())?;
                self.moof_count += 1;
                self.moof_dur += parse_moof_duration(
                    &moof_bytes,
                    &self.trex_defaults,
                    self.audio_track_id,
                );
            }
            offset += size;
        }
        Ok(())
    }

    fn inspect_moov(&mut self, offset: u64, size: u64) -> std::result::Result<(), ()> {
        self.file.seek(SeekFrom::Start(offset)).map_err(|_| ())?;
        let mut moov_bytes = vec![0u8; size as usize];
        self.file.read_exact(&mut moov_bytes).map_err(|_| ())?;
        for (start, end) in find_path(&moov_bytes, &[*b"moov", *b"mvhd"]).map_err(|_| ())? {
            let (ts, dur) = parse_mvhd_duration(&moov_bytes[start..end]);
            self.mvhd_ts = ts;
            self.mvhd_dur = dur;
        }
        for (start, end) in
            find_path(&moov_bytes, &[*b"moov", *b"mvex", *b"mehd"]).map_err(|_| ())?
        {
            let payload = &moov_bytes[start..end];
            if payload.len() >= 8 {
                let version = payload[0];
                if version == 0 {
                    self.mehd_dur = be_u32(payload, 4) as u64;
                } else if version == 1 && payload.len() >= 12 {
                    self.mehd_dur = be_u64(payload, 4);
                }
            }
        }
        for (start, end) in
            find_path(&moov_bytes, &[*b"moov", *b"mvex", *b"trex"]).map_err(|_| ())?
        {
            let payload = &moov_bytes[start..end];
            if payload.len() >= 20 {
                let tid = be_u32(payload, 4);
                let ddur = be_u32(payload, 12);
                self.trex_defaults.insert(tid, ddur);
            }
        }
        for (tstart, tend) in
            find_path(&moov_bytes, &[*b"moov", *b"trak"]).map_err(|_| ())?
        {
            let trak_slice = &moov_bytes[tstart..tend];
            let mut handler = String::new();
            for (h_s, h_e) in find_path(trak_slice, &[*b"mdia", *b"hdlr"]).map_err(|_| ())? {
                let hp = &moov_bytes[tstart + h_s..tstart + h_e];
                if hp.len() >= 12 {
                    handler = latin1(&hp[8..12]);
                }
            }
            if !handler.is_empty() && handler != "soun" && self.codec.is_some() {
                continue;
            }
            for (tk_s, tk_e) in find_path(trak_slice, &[*b"tkhd"]).map_err(|_| ())? {
                let tkp = &moov_bytes[tstart + tk_s..tstart + tk_e];
                if tkp.len() >= 20 {
                    let version = tkp[0];
                    let tid_off = if version == 0 { 12 } else { 20 };
                    if tid_off + 4 <= tkp.len() {
                        self.audio_track_id = Some(be_u32(tkp, tid_off));
                    }
                }
            }
            for (md_s, md_e) in
                find_path(trak_slice, &[*b"mdia", *b"mdhd"]).map_err(|_| ())?
            {
                let (ts, dur) = parse_mvhd_duration(&moov_bytes[tstart + md_s..tstart + md_e]);
                if ts > 0 {
                    self.mdhd_ts = ts;
                    self.mdhd_dur = dur;
                }
            }
            for (st_s, st_e) in
                find_path(trak_slice, &[*b"mdia", *b"minf", *b"stbl", *b"stsd"])
                    .map_err(|_| ())?
            {
                let stsd_p = &moov_bytes[tstart + st_s..tstart + st_e];
                if stsd_p.len() < 16 {
                    continue;
                }
                let Ok(entries) = iter_boxes(stsd_p, 8, stsd_p.len()) else {
                    continue;
                };
                for entry in entries {
                    self.codec = Some(latin1(&entry.kind));
                    let ep = &stsd_p[entry.payload_start()..entry.end()];
                    if ep.len() >= 28 {
                        let sr_fixed = be_u32(ep, 24);
                        let sr_int = sr_fixed >> 16;
                        if sr_int >= 8000 {
                            self.stsd_sample_rate = Some(sr_int as i64);
                        }
                        let child_off =
                            sample_entry_child_start(stsd_p, &entry.kind, entry.payload_start(), entry.end())
                                - entry.payload_start();
                        let mut alac_subs: Vec<BmffBox> = Vec::new();
                        if let Ok(subs) = iter_boxes(ep, child_off, ep.len()) {
                            for sub in subs {
                                if sub.kind == *b"alac" {
                                    alac_subs.push(sub);
                                } else if sub.kind == *b"wave" {
                                    if let Ok(wave_subs) =
                                        iter_boxes(ep, sub.payload_start(), sub.end())
                                    {
                                        for w in wave_subs {
                                            if w.kind == *b"alac" {
                                                alac_subs.push(w);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        for sub in alac_subs {
                            let ap = &ep[sub.payload_start()..sub.end()];
                            if ap.len() >= 28 {
                                let sr32 = be_u32(ap, 24);
                                if (8000..=768000).contains(&sr32) {
                                    self.alac_sample_rate = Some(sr32 as i64);
                                }
                            }
                        }
                    }
                    break;
                }
            }
            if handler == "soun" {
                break;
            }
        }
        Ok(())
    }
}

/// Stream-inspect an MP4/M4A/fMP4 artifact without external tools.
pub fn inspect_mp4_artifact(path: &Path) -> ArtifactInspection {
    let file_size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let Ok(mut file) = File::open(path) else {
        return ArtifactInspection {
            bytes: file_size,
            ..ArtifactInspection::default()
        };
    };
    let mut state = InspectState {
        file: &mut file,
        file_size,
        box_types: Vec::new(),
        mvhd_ts: 0,
        mvhd_dur: 0,
        mehd_dur: 0,
        mdhd_ts: 0,
        mdhd_dur: 0,
        audio_track_id: None,
        trex_defaults: BTreeMap::new(),
        stsd_sample_rate: None,
        alac_sample_rate: None,
        codec: None,
        sidx_ts: 0,
        sidx_dur: 0,
        moof_dur: 0,
        moof_count: 0,
    };
    if file_size >= 8 {
        let _ = state.run();
    }
    let duration_ms = if state.moof_dur > 0 && state.mdhd_ts > 0 {
        Some(py_round(
            state.moof_dur as f64 * 1000.0 / state.mdhd_ts as f64,
        ))
    } else if state.sidx_dur > 0 && state.sidx_ts > 0 {
        Some(py_round(
            state.sidx_dur as f64 * 1000.0 / state.sidx_ts as f64,
        ))
    } else if state.mehd_dur > 0 && state.mvhd_ts > 0 {
        Some(py_round(
            state.mehd_dur as f64 * 1000.0 / state.mvhd_ts as f64,
        ))
    } else if state.mdhd_dur > 0 && state.mdhd_ts > 0 {
        Some(py_round(
            state.mdhd_dur as f64 * 1000.0 / state.mdhd_ts as f64,
        ))
    } else if state.mvhd_dur > 0 && state.mvhd_ts > 0 {
        Some(py_round(
            state.mvhd_dur as f64 * 1000.0 / state.mvhd_ts as f64,
        ))
    } else {
        None
    };
    let sample_rate = if let Some(alac) = state.alac_sample_rate {
        Some(alac)
    } else if (8000..=768000).contains(&state.mdhd_ts)
        && (state.stsd_sample_rate.is_none() || state.mdhd_ts > 65535)
    {
        Some(state.mdhd_ts as i64)
    } else if let Some(stsd) = state.stsd_sample_rate {
        Some(stsd)
    } else if (8000..=768000).contains(&state.mdhd_ts) {
        Some(state.mdhd_ts as i64)
    } else {
        None
    };
    ArtifactInspection {
        bytes: file_size,
        duration_ms,
        sample_rate,
        codec: state.codec,
        moof_count: state.moof_count,
        boxes: state.box_types.into_iter().take(16).collect(),
    }
}

/// Parameters for [`verify_downloaded_artifact`].
#[derive(Debug, Clone)]
pub struct VerificationParams {
    pub declared_duration_ms: Option<i64>,
    pub playlist_duration_ms: Option<i64>,
    pub declared_sample_rate: Option<i64>,
    pub variant_sample_rate: Option<i64>,
    pub declared_file_size: Option<i64>,
    pub expected_stream_bytes: Option<i64>,
    pub chunks_info: Option<ChunksInfo>,
    pub is_hls_stream: bool,
    pub duration_tolerance_ratio: f64,
    pub duration_tolerance_ms: i64,
    pub size_tolerance_ratio: f64,
}

impl Default for VerificationParams {
    fn default() -> Self {
        Self {
            declared_duration_ms: None,
            playlist_duration_ms: None,
            declared_sample_rate: None,
            variant_sample_rate: None,
            declared_file_size: None,
            expected_stream_bytes: None,
            chunks_info: None,
            is_hls_stream: true,
            duration_tolerance_ratio: 0.05,
            duration_tolerance_ms: 3000,
            size_tolerance_ratio: 0.25,
        }
    }
}

/// Actual artifact properties reported by verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedActual {
    pub bytes: i64,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub codec: Option<String>,
}

/// Declared reference values reported by verification.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedDeclared {
    pub duration_ms: Option<i64>,
    pub playlist_duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub dispatch_sample_rate: Option<i64>,
    pub expected_stream_bytes: Option<i64>,
    pub dispatch_asset_file_size: Option<i64>,
    pub chunks: Value,
}

/// Result of [`verify_downloaded_artifact`].
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationResult {
    pub ok: bool,
    pub warnings: Vec<String>,
    pub actual: VerifiedActual,
    pub declared: VerifiedDeclared,
}

impl VerificationResult {
    pub fn to_dict(&self) -> Map<String, Value> {
        let mut actual = Map::new();
        actual.insert("bytes".to_owned(), Value::from(self.actual.bytes));
        actual.insert(
            "duration_ms".to_owned(),
            self.actual.duration_ms.map(Value::from).unwrap_or(Value::Null),
        );
        actual.insert(
            "sample_rate".to_owned(),
            self.actual.sample_rate.map(Value::from).unwrap_or(Value::Null),
        );
        actual.insert(
            "codec".to_owned(),
            self.actual
                .codec
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
        );
        let mut declared = Map::new();
        declared.insert(
            "duration_ms".to_owned(),
            self.declared
                .duration_ms
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert(
            "playlist_duration_ms".to_owned(),
            self.declared
                .playlist_duration_ms
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert(
            "sample_rate".to_owned(),
            self.declared
                .sample_rate
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert(
            "dispatch_sample_rate".to_owned(),
            self.declared
                .dispatch_sample_rate
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert(
            "expected_stream_bytes".to_owned(),
            self.declared
                .expected_stream_bytes
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert(
            "dispatch_asset_file_size".to_owned(),
            self.declared
                .dispatch_asset_file_size
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        declared.insert("chunks".to_owned(), self.declared.chunks.clone());
        let mut data = Map::new();
        data.insert("ok".to_owned(), Value::Bool(self.ok));
        data.insert(
            "warnings".to_owned(),
            Value::Array(self.warnings.iter().cloned().map(Value::String).collect()),
        );
        data.insert("actual".to_owned(), Value::Object(actual));
        data.insert("declared".to_owned(), Value::Object(declared));
        data
    }
}

/// Verify downloaded MP4/M4A duration, sample rate, size, and applicable chunk hashes.
pub fn verify_downloaded_artifact(
    path: &Path,
    params: &VerificationParams,
) -> Result<VerificationResult> {
    let actual = inspect_mp4_artifact(path);
    let mut warnings: Vec<String> = Vec::new();
    let actual_bytes = actual.bytes as i64;
    let actual_duration_ms = actual.duration_ms;
    let actual_sample_rate = actual.sample_rate;

    if actual_bytes <= 0 {
        warnings.push("Artifact file is empty (0 bytes)".to_owned());
    }

    let declared_duration_ms = params.declared_duration_ms;
    let playlist_duration_ms = params.playlist_duration_ms;
    let declared_positive = declared_duration_ms
        .filter(|value| *value > 0);
    let (ref_duration_ms, ref_duration_source) = if let Some(value) = declared_positive {
        (Some(value), Some("declared"))
    } else if playlist_duration_ms.filter(|value| *value != 0).is_some() {
        (playlist_duration_ms, Some("playlist"))
    } else {
        (None, None)
    };
    if let (Some(ref_duration), Some(actual_duration)) = (
        ref_duration_ms.filter(|value| *value != 0),
        actual_duration_ms.filter(|value| *value != 0),
    ) {
        let tolerance = params
            .duration_tolerance_ms
            .max(py_round(ref_duration as f64 * params.duration_tolerance_ratio));
        let diff = (actual_duration - ref_duration).abs();
        if diff > tolerance {
            warnings.push(format!(
                "Artifact duration mismatch: actual {:.2}s, declared ({}) {:.2}s (delta {:.2}s > tolerance {:.2}s)",
                actual_duration as f64 / 1000.0,
                ref_duration_source.unwrap_or(""),
                ref_duration as f64 / 1000.0,
                diff as f64 / 1000.0,
                tolerance as f64 / 1000.0
            ));
        }
    }

    let expected_sr = match params.variant_sample_rate.filter(|value| *value > 0) {
        Some(value) => Some(value),
        None => {
            if params.is_hls_stream {
                None
            } else {
                params.declared_sample_rate
            }
        }
    };
    if let (Some(expected), Some(actual_sr)) = (
        expected_sr.filter(|value| *value != 0),
        actual_sample_rate.filter(|value| *value != 0),
    ) {
        if actual_sr != expected {
            warnings.push(format!(
                "Artifact sample rate mismatch: actual {actual_sr} Hz, declared {expected} Hz"
            ));
        }
    }

    let ref_size = match params.expected_stream_bytes.filter(|value| *value > 0) {
        Some(value) => Some(value),
        None => {
            if params.is_hls_stream {
                None
            } else {
                params.declared_file_size
            }
        }
    };
    if let Some(ref_size) = ref_size.filter(|value| *value != 0) {
        if actual_bytes > 0 {
            let min_expected = py_round(ref_size as f64 * (1.0 - params.size_tolerance_ratio));
            if actual_bytes < min_expected {
                warnings.push(format!(
                    "Artifact size is significantly below declared stream size: actual {actual_bytes} B, expected floor {min_expected} B (reference {ref_size} B)"
                ));
            }
        }
    }

    let mut chunks_report = {
        let mut data = Map::new();
        data.insert("applicable".to_owned(), Value::Bool(false));
        data.insert("ok".to_owned(), Value::Bool(true));
        data.insert("checked_chunks".to_owned(), Value::from(0));
        data.insert(
            "reason".to_owned(),
            Value::String("no chunks/hashes metadata".to_owned()),
        );
        Value::Object(data)
    };
    if let Some(chunks_info) = &params.chunks_info {
        if chunks_info.hash_count != 0 {
            if params.is_hls_stream {
                let mut data = Map::new();
                data.insert("applicable".to_owned(), Value::Bool(false));
                data.insert("ok".to_owned(), Value::Bool(true));
                data.insert("checked_chunks".to_owned(), Value::from(0));
                data.insert(
                    "hash_count".to_owned(),
                    Value::from(chunks_info.hash_count as u64),
                );
                data.insert(
                    "chunk_size".to_owned(),
                    Value::from(chunks_info.chunk_size),
                );
                data.insert(
                    "reason".to_owned(),
                    Value::String(
                        "HLS decrypted fMP4 stream differs from legacy single-file asset chunk hashes"
                            .to_owned(),
                    ),
                );
                chunks_report = Value::Object(data);
            } else {
                let report =
                    verify_chunk_hashes(path, chunks_info.chunk_size, &chunks_info.hashes)?;
                if report.applicable && !report.ok {
                    warnings.push(format!(
                        "Artifact chunk hash mismatch: {}",
                        report.reason.clone().unwrap_or_default()
                    ));
                }
                chunks_report = report.to_value();
            }
        }
    }

    Ok(VerificationResult {
        ok: warnings.is_empty(),
        warnings,
        actual: VerifiedActual {
            bytes: actual_bytes,
            duration_ms: actual_duration_ms,
            sample_rate: actual_sample_rate,
            codec: actual.codec,
        },
        declared: VerifiedDeclared {
            duration_ms: declared_duration_ms,
            playlist_duration_ms,
            sample_rate: expected_sr,
            dispatch_sample_rate: params.declared_sample_rate,
            expected_stream_bytes: params.expected_stream_bytes,
            dispatch_asset_file_size: params.declared_file_size,
            chunks: chunks_report,
        },
    })
}
