//! ALAC damaged escape-frame detection, bit-exact decoding, and constrained
//! last-sample recovery.
//!
//! Rust port of hiro/alac_repair.py (AGPL-3.0, reimplemented). Uncompressed
//! (escape) ALAC frames are 4 bytes longer than raw PCM; when packaged under
//! glibc the trailing 4 bytes can be overwritten with heap chunk metadata.
//! This module detects such damage, decodes ALAC packets (Rice + LPC) in pure
//! Rust, and reconstructs the missing last sample with a bilateral multi-channel
//! VAR model so decoders do not drop the frame. Recovery is perceptual, not
//! bit-perfect: it restores valid ALAC framing (END=111 + zero padding).
//!
//! NOTE: hiro's `write_alac_broken_tag` (embed the AlacBroken freeform tag into
//! a file) depends on `media_pipeline.write_mp4_freeform_tag` and is wired up
//! with the stage-5 orchestration layer, not here.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{Error, Result};
use crate::media::{find_path, iter_boxes, sample_entry_child_start};

/// Seconds between the ISO BMFF / QuickTime epoch (1904-01-01) and Unix epoch.
pub const MAC_EPOCH_UNIX_OFFSET: i64 = 2_082_844_800;
/// Cross-tool cap on listed damaged frames in the AlacBroken tag.
pub const MAX_ALAC_BROKEN_FRAMES: usize = 50;
pub const ALAC_VERDICT_NO_END: &str = "noEnd";
pub const ALAC_VERDICT_HIDDEN: &str = "hidden";
pub const ALAC_VERDICT_OVERSIZE: &str = "oversize";

const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;
/// Known little-endian uint32 glibc heap chunk-size signatures.
const KNOWN_CHUNK_SIZE_LE32: [u32; 4] = [0x4010, 0x6010, 0x8010, 0x8050];

/// Source container packaging metadata from `moov/mvhd` and `moov/udta/swre`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlacPackageInfo {
    pub packaged_at: String,
    pub packager: String,
}

/// Parsed 24-byte ALACSpecificConfig from the `alac` magic cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlacConfig {
    pub frame_length: u64,
    pub compatible_version: u32,
    pub bit_depth: u32,
    pub pb: u32,
    pub mb: u32,
    pub kb: u32,
    pub channels: u32,
    pub max_run: u32,
    pub max_frame_bytes: u64,
    pub avg_bit_rate: u32,
    pub sample_rate: u32,
}

/// Byte location of one ALAC packet inside an MP4/fMP4 stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketLocation {
    pub index: u32,
    pub offset: u64,
    pub size: u64,
}

/// Diagnostic record for one damaged ALAC escape frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamagedFrame {
    pub frame_index: u32,
    pub offset: u64,
    pub size: u64,
    pub bit_depth: u32,
    pub channels: u32,
    pub sample_rate: u32,
    pub sample_count: u64,
    pub tail4: Vec<u8>,
    pub tail4_le32: u32,
    pub escape_ok: bool,
    pub chunk_size_match: bool,
    pub invisible_to_end_check: bool,
    pub corrupted_l: Option<i64>,
    pub corrupted_r: Option<i64>,
    pub l_anchor_range: Option<(i64, i64)>,
    pub r_sign_bit: Option<u32>,
}

impl DamagedFrame {
    /// Cross-tool tail-damage verdict (`hidden` or `noEnd`).
    pub fn verdict(&self) -> &'static str {
        if self.invisible_to_end_check {
            ALAC_VERDICT_HIDDEN
        } else {
            ALAC_VERDICT_NO_END
        }
    }
}

/// Result of scanning an ALAC MP4/fMP4 for damaged escape frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub config: AlacConfig,
    pub container_kind: String,
    pub total_frames: u32,
    pub escape_frames: u32,
    pub damaged_frames: Vec<DamagedFrame>,
    pub packaged_at: String,
    pub packager: String,
}

/// Before/after details for one repaired escape frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRepairRecord {
    pub frame_index: u32,
    pub offset: u64,
    pub size: u64,
    pub bit_depth: u32,
    pub method: &'static str,
    pub bit_perfect: bool,
    pub corrupted_l: i64,
    pub corrupted_r: Option<i64>,
    pub repaired_l: i64,
    pub repaired_r: Option<i64>,
    pub old_tail4: Vec<u8>,
    pub new_tail4: Vec<u8>,
    pub channel_correlation: f64,
    pub candidates_evaluated: i64,
    pub cost_before: f64,
    pub cost_after: f64,
    pub elapsed_ms: f64,
}

/// Summary of repairing an ALAC MP4/fMP4 payload.
#[derive(Debug, Clone, PartialEq)]
pub struct RepairReport {
    pub config: AlacConfig,
    pub container_kind: String,
    pub total_frames: u32,
    pub escape_frames: u32,
    pub damaged_count: u32,
    pub repaired_count: u32,
    pub records: Vec<FrameRepairRecord>,
    pub damaged_frames: Vec<DamagedFrame>,
    pub packaged_at: String,
    pub packager: String,
}

/// Tunable repair parameters (mirrors hiro keyword defaults).
#[derive(Debug, Clone, Copy)]
pub struct RepairParams {
    pub order: u32,
    pub half_window: u32,
    pub r_search_radius: u32,
}

impl Default for RepairParams {
    fn default() -> Self {
        Self {
            order: 16,
            half_window: 512,
            r_search_radius: 16,
        }
    }
}

// ---------------------------------------------------------------------------
// Small integer helpers
// ---------------------------------------------------------------------------

fn sign_extend(val: i64, bits: u32) -> i64 {
    if bits == 0 || bits >= 64 {
        return val;
    }
    let mask = (1u64 << bits) - 1;
    let sign_bit = 1u64 << (bits - 1);
    let v = (val as u64) & mask;
    if v & sign_bit != 0 {
        (v | !mask) as i64
    } else {
        v as i64
    }
}

/// Python-style `int.bit_length()` for i64 (works for negatives via abs).
fn bit_length_i64(x: i64) -> i64 {
    let v = x.unsigned_abs();
    if v == 0 {
        0
    } else {
        64 - v.leading_zeros() as i64
    }
}

/// Arithmetic right shift that matches Python's floor semantics for shift >= 64.
fn arith_shr(x: i64, shift: u64) -> i64 {
    if shift >= 64 {
        if x < 0 {
            -1
        } else {
            0
        }
    } else {
        x >> shift
    }
}

// ---------------------------------------------------------------------------
// Escape-frame detector
// ---------------------------------------------------------------------------

/// Strict check for ALAC escape (uncompressed) frames.
///
/// Returns `None` for compressed frames (unaffected by the tail bug), `Some(true)`
/// for escape frames ending strictly in `111` + zero padding, `Some(false)` for
/// escape frames with malformed or non-zero trailing bits.
pub fn escape_frame_ok(pkt: &[u8], frame_len: u64, channels: u64, bits: u64) -> Option<bool> {
    if pkt.len() < 3 {
        return None;
    }
    let total = (pkt.len() * 8) as u64;
    let hdr = u32_to_u64_be(&pkt[0..3]) >> 1; // top 23 bits
    if hdr & 1 == 0 {
        return None;
    }
    let mut n = frame_len;
    let mut body = 23u64;
    if (hdr >> 3) & 1 == 1 {
        if total < 55 {
            return Some(false);
        }
        let hdr55 = u64_from_be(&pkt[0..7]) >> 1;
        n = hdr55 & 0xFFFF_FFFF;
        body = 55;
    }
    let end = body + n * channels * bits;
    let rest = total as i64 - end as i64;
    if rest < 3 {
        return Some(false);
    }
    let rest = rest as u64;
    let need_bytes = ((rest + 7) / 8) as usize;
    let start = pkt.len() - need_bytes;
    let mut tail = u64_from_be(&pkt[start..pkt.len()]);
    tail &= (1u64 << rest) - 1;
    Some(tail == (0b111u64 << (rest - 3)))
}

/// `True` if `tail4` matches known glibc heap chunk-size LE32 constants.
pub fn is_chunk_size_signature(tail4: &[u8], bit_depth: Option<u32>) -> bool {
    if tail4.len() != 4 {
        return false;
    }
    let le32 = u32::from_le_bytes([tail4[0], tail4[1], tail4[2], tail4[3]]);
    match bit_depth {
        Some(16) => matches!(le32, 0x4010 | 0x6010 | 0x8050),
        Some(24) => matches!(le32, 0x6010 | 0x8010),
        _ => KNOWN_CHUNK_SIZE_LE32.contains(&le32),
    }
}

/// `(sample_count, rest_bits, tail_value)` for an escape packet.
fn escape_tail_bits(pkt: &[u8], frame_len: u64, channels: u64, bits: u64) -> (u64, i64, u64) {
    let total = (pkt.len() * 8) as u64;
    if pkt.len() < 3 {
        return (frame_len, total as i64 - (23 + frame_len * channels * bits) as i64, 0);
    }
    let hdr = u32_to_u64_be(&pkt[0..3]) >> 1;
    let mut n = frame_len;
    let mut body = 23u64;
    if (hdr >> 3) & 1 == 1 && total >= 55 {
        let hdr55 = u64_from_be(&pkt[0..7]) >> 1;
        n = hdr55 & 0xFFFF_FFFF;
        body = 55;
    }
    let rest = total as i64 - (body + n * channels * bits) as i64;
    if rest <= 0 {
        return (n, rest, 0);
    }
    let rest_u = rest as u64;
    let need_bytes = ((rest_u + 7) / 8) as usize;
    let start = pkt.len() - need_bytes;
    let mut tail = u64_from_be(&pkt[start..pkt.len()]);
    tail &= (1u64 << rest_u) - 1;
    (n, rest, tail)
}

fn u32_to_u64_be(b: &[u8]) -> u64 {
    let mut v = 0u64;
    for &x in b {
        v = (v << 8) | x as u64;
    }
    v
}

fn u64_from_be(b: &[u8]) -> u64 {
    let mut v = 0u64;
    for &x in b {
        v = (v << 8) | x as u64;
    }
    v
}

// ---------------------------------------------------------------------------
// Container parsing
// ---------------------------------------------------------------------------

fn parse_alac_config_from_stsd(data: &[u8], stsd_start: usize, stsd_end: usize) -> Option<AlacConfig> {
    if stsd_start + 8 > stsd_end {
        return None;
    }
    let entries = iter_boxes(data, stsd_start + 8, stsd_end).ok()?;
    for entry in entries {
        if entry.kind != *b"alac" {
            continue;
        }
        let child_start = sample_entry_child_start(data, &entry.kind, entry.payload_start(), entry.end());
        if child_start + 8 > entry.end() {
            continue;
        }
        let mut alac_boxes: Vec<(usize, usize)> = Vec::new();
        for sub in iter_boxes(data, child_start, entry.end()).ok()? {
            if sub.kind == *b"alac" {
                alac_boxes.push((sub.payload_start(), sub.end()));
            } else if sub.kind == *b"wave" {
                for nested in iter_boxes(data, sub.payload_start(), sub.end()).ok()? {
                    if nested.kind == *b"alac" {
                        alac_boxes.push((nested.payload_start(), nested.end()));
                    }
                }
            }
        }
        for (pl_start, pl_end) in alac_boxes {
            let pl = &data[pl_start..pl_end];
            let cfg_bytes: &[u8] = if pl.len() >= 28 {
                &pl[4..28]
            } else if pl.len() == 24 {
                pl
            } else {
                continue;
            };
            // struct.unpack(">IBBBBBBHIII", cfg_bytes) — 24 bytes.
            if cfg_bytes.len() < 24 {
                continue;
            }
            return Some(AlacConfig {
                frame_length: u32::from_be_bytes(cfg_bytes[0..4].try_into().unwrap()) as u64,
                compatible_version: cfg_bytes[4] as u32,
                bit_depth: cfg_bytes[5] as u32,
                pb: cfg_bytes[6] as u32,
                mb: cfg_bytes[7] as u32,
                kb: cfg_bytes[8] as u32,
                channels: cfg_bytes[9] as u32,
                max_run: u16::from_be_bytes([cfg_bytes[10], cfg_bytes[11]]) as u32,
                max_frame_bytes: u32::from_be_bytes(cfg_bytes[12..16].try_into().unwrap()) as u64,
                avg_bit_rate: u32::from_be_bytes(cfg_bytes[16..20].try_into().unwrap()) as u32,
                sample_rate: u32::from_be_bytes(cfg_bytes[20..24].try_into().unwrap()) as u32,
            });
        }
    }
    None
}

fn parse_tkhd_track_id(data: &[u8], trak_start: usize, trak_end: usize) -> Option<u32> {
    for box_ in iter_boxes(data, trak_start, trak_end).ok()? {
        if box_.kind == *b"tkhd" {
            let pl = &data[box_.payload_start()..box_.end()];
            if pl.len() < 20 {
                return None;
            }
            let version = pl[0];
            let off = if version == 1 { 20 } else { 12 };
            if pl.len() >= off + 4 {
                return Some(u32::from_be_bytes(pl[off..off + 4].try_into().unwrap()));
            }
        }
    }
    None
}

/// Locate the ALAC track inside `moov` (skipping `free`/`skip` boxes).
/// Returns (config, track_id, moov_span, stbl_span).
fn find_alac_track(data: &[u8]) -> Result<(AlacConfig, Option<u32>, (usize, usize), (usize, usize))> {
    let mut moov_box = None;
    for box_ in iter_boxes(data, 0, data.len())? {
        if box_.kind == *b"moov" {
            moov_box = Some(box_);
            break;
        }
    }
    let moov_box = moov_box.ok_or_else(|| Error::new("no moov box found in ALAC container"))?;
    let moov_span = (moov_box.payload_start(), moov_box.end());
    for trak in iter_boxes(data, moov_span.0, moov_span.1)? {
        if trak.kind != *b"trak" {
            continue;
        }
        let trak_bytes = &data[trak.start..trak.end()];
        let stbl_spans = find_path(trak_bytes, &[*b"trak", *b"mdia", *b"minf", *b"stbl"])?;
        if stbl_spans.is_empty() {
            continue;
        }
        let stbl_start = trak.start + stbl_spans[0].0;
        let stbl_end = trak.start + stbl_spans[0].1;
        for child in iter_boxes(data, stbl_start, stbl_end)? {
            if child.kind == *b"stsd" {
                if let Some(cfg) = parse_alac_config_from_stsd(data, child.payload_start(), child.end()) {
                    let track_id = parse_tkhd_track_id(data, trak.payload_start(), trak.end());
                    return Ok((cfg, track_id, moov_span, (stbl_start, stbl_end)));
                }
            }
        }
    }
    Err(Error::new("no ALAC sample entry found in moov"))
}

/// Parse sample offsets and sizes from a classic MP4 `stbl`.
fn parse_stbl_packets(data: &[u8], stbl_start: usize, stbl_end: usize) -> Result<Vec<PacketLocation>> {
    let mut stsz_pl: Option<&[u8]> = None;
    let mut stsc_pl: Option<&[u8]> = None;
    let mut chunk_offsets: Vec<u64> = Vec::new();
    for box_ in iter_boxes(data, stbl_start, stbl_end)? {
        let pl = &data[box_.payload_start()..box_.end()];
        if box_.kind == *b"stsz" {
            stsz_pl = Some(pl);
        } else if box_.kind == *b"stsc" {
            stsc_pl = Some(pl);
        } else if box_.kind == *b"stco" {
            if pl.len() < 8 {
                continue;
            }
            let count = u32::from_be_bytes(pl[4..8].try_into().unwrap()) as usize;
            chunk_offsets.clear();
            for i in 0..count {
                let off = 8 + 4 * i;
                if off + 4 > pl.len() {
                    break;
                }
                chunk_offsets.push(u32::from_be_bytes(pl[off..off + 4].try_into().unwrap()) as u64);
            }
        } else if box_.kind == *b"co64" {
            if pl.len() < 8 {
                continue;
            }
            let count = u32::from_be_bytes(pl[4..8].try_into().unwrap()) as usize;
            chunk_offsets.clear();
            for i in 0..count {
                let off = 8 + 8 * i;
                if off + 8 > pl.len() {
                    break;
                }
                chunk_offsets.push(u64::from_be_bytes(pl[off..off + 8].try_into().unwrap()));
            }
        }
    }
    let stsz_pl = match stsz_pl {
        Some(p) if !chunk_offsets.is_empty() => p,
        _ => return Ok(Vec::new()),
    };
    let stsc_pl = match stsc_pl {
        Some(p) => p,
        None => return Ok(Vec::new()),
    };
    if stsz_pl.len() < 12 {
        return Ok(Vec::new());
    }
    let sample_size_const = u32::from_be_bytes(stsz_pl[4..8].try_into().unwrap()) as u64;
    let sample_count = u32::from_be_bytes(stsz_pl[8..12].try_into().unwrap()) as usize;
    if sample_count == 0 {
        return Ok(Vec::new());
    }
    let sizes: Vec<u64> = if sample_size_const != 0 {
        vec![sample_size_const; sample_count]
    } else {
        let mut v = Vec::with_capacity(sample_count);
        for i in 0..sample_count {
            let off = 12 + 4 * i;
            if off + 4 > stsz_pl.len() {
                break;
            }
            v.push(u32::from_be_bytes(stsz_pl[off..off + 4].try_into().unwrap()) as u64);
        }
        v
    };
    if stsc_pl.len() < 8 {
        return Ok(Vec::new());
    }
    let stsc_count = u32::from_be_bytes(stsc_pl[4..8].try_into().unwrap()) as usize;
    let mut stsc_entries: Vec<(u64, u64)> = Vec::new();
    for i in 0..stsc_count {
        let base = 8 + 12 * i;
        if base + 8 > stsc_pl.len() {
            break;
        }
        let first_chunk = u32::from_be_bytes(stsc_pl[base..base + 4].try_into().unwrap()) as u64;
        let spc = u32::from_be_bytes(stsc_pl[base + 4..base + 8].try_into().unwrap()) as u64;
        stsc_entries.push((first_chunk, spc));
    }

    let mut packets = Vec::new();
    let mut sample_idx = 0usize;
    let num_chunks = chunk_offsets.len();
    for (idx_e, &(first_chunk, spc)) in stsc_entries.iter().enumerate() {
        let next_chunk = if idx_e + 1 < stsc_entries.len() {
            stsc_entries[idx_e + 1].0
        } else {
            (num_chunks + 1) as u64
        };
        let mut chunk_1based = first_chunk;
        while chunk_1based < next_chunk.min((num_chunks + 1) as u64) {
            if chunk_1based == 0 || (chunk_1based - 1) as usize >= num_chunks {
                chunk_1based += 1;
                continue;
            }
            let mut cursor = chunk_offsets[(chunk_1based - 1) as usize];
            for _ in 0..spc {
                if sample_idx >= sizes.len() {
                    return Ok(packets);
                }
                let sz = sizes[sample_idx];
                packets.push(PacketLocation {
                    index: sample_idx as u32,
                    offset: cursor,
                    size: sz,
                });
                cursor += sz;
                sample_idx += 1;
            }
            chunk_1based += 1;
        }
    }
    Ok(packets)
}

/// Per-track default sample sizes declared by `mvex/trex`.
fn trex_default_sizes(data: &[u8], moov_span: (usize, usize)) -> HashMap<u32, u64> {
    let mut sizes = HashMap::new();
    let Ok(boxes) = iter_boxes(data, moov_span.0, moov_span.1) else {
        return sizes;
    };
    for box_ in boxes {
        if box_.kind != *b"mvex" {
            continue;
        }
        let Ok(subs) = iter_boxes(data, box_.payload_start(), box_.end()) else {
            continue;
        };
        for sub in subs {
            if sub.kind != *b"trex" {
                continue;
            }
            let pl = &data[sub.payload_start()..sub.end()];
            if pl.len() >= 20 {
                let track_id = u32::from_be_bytes(pl[4..8].try_into().unwrap());
                let default_size = u32::from_be_bytes(pl[16..20].try_into().unwrap()) as u64;
                sizes.insert(track_id, default_size);
            }
        }
    }
    sizes
}

/// Payload offset of the `mdat` that follows `top_boxes[moof_index]`.
fn next_mdat_payload_start(top_boxes: &[crate::media::BmffBox], moof_index: usize) -> Option<usize> {
    for j in (moof_index + 1)..top_boxes.len() {
        if top_boxes[j].kind == *b"mdat" {
            return Some(top_boxes[j].payload_start());
        }
        if top_boxes[j].kind == *b"moof" {
            return None;
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn packets_from_moof(
    moof_bytes: &[u8],
    moof_start: usize,
    trex_sizes: &HashMap<u32, u64>,
    target_track_id: Option<u32>,
    mdat_payload_start: Option<usize>,
    file_size: usize,
    first_index: u32,
) -> Result<Vec<PacketLocation>> {
    let mut packets = Vec::new();
    let mut pkt_index = first_index;
    for (traf_start, traf_end) in find_path(moof_bytes, &[*b"moof", *b"traf"])? {
        let children = iter_boxes(moof_bytes, traf_start, traf_end)?;
        let tfhds: Vec<_> = children.iter().filter(|c| c.kind == *b"tfhd").collect();
        let truns: Vec<_> = children.iter().filter(|c| c.kind == *b"trun").collect();
        if truns.is_empty() {
            continue;
        }
        let mut track_id = target_track_id.unwrap_or(1);
        let mut default_size = trex_sizes.get(&track_id).copied().unwrap_or(0);
        let mut base_data_offset = moof_start as i64;
        if let Some(tfhd) = tfhds.first() {
            let pl = &moof_bytes[tfhd.payload_start()..tfhd.end()];
            if pl.len() < 8 {
                continue;
            }
            let flags = u32::from_be_bytes([0, pl[1], pl[2], pl[3]]);
            track_id = u32::from_be_bytes(pl[4..8].try_into().unwrap());
            if let Some(target) = target_track_id {
                if track_id != target {
                    continue;
                }
            }
            default_size = trex_sizes.get(&track_id).copied().unwrap_or(0);
            let mut pos = 8usize;
            if flags & 0x000001 != 0 {
                if pos + 8 > pl.len() {
                    continue;
                }
                base_data_offset = i64::from_be_bytes(pl[pos..pos + 8].try_into().unwrap());
                pos += 8;
            }
            if flags & 0x000002 != 0 {
                pos += 4;
            }
            if flags & 0x000008 != 0 {
                pos += 4;
            }
            if flags & 0x000010 != 0 {
                if pos + 4 > pl.len() {
                    continue;
                }
                default_size = u32::from_be_bytes(pl[pos..pos + 4].try_into().unwrap()) as u64;
            }
        }
        let mut cursor: Option<i64> = None;
        for trun in &truns {
            let pl = &moof_bytes[trun.payload_start()..trun.end()];
            if pl.len() < 8 {
                continue;
            }
            let flags = u32::from_be_bytes([0, pl[1], pl[2], pl[3]]);
            let count = u32::from_be_bytes(pl[4..8].try_into().unwrap()) as usize;
            let mut pos = 8usize;
            if flags & 0x000001 != 0 {
                if pos + 4 > pl.len() {
                    continue;
                }
                let data_off = i32::from_be_bytes(pl[pos..pos + 4].try_into().unwrap()) as i64;
                pos += 4;
                cursor = Some(base_data_offset + data_off);
            } else if cursor.is_none() {
                let mdat = match mdat_payload_start {
                    Some(m) => m as i64,
                    None => {
                        return Err(Error::new("moof/trun without data_offset or following mdat"));
                    }
                };
                cursor = Some(mdat);
            }
            if flags & 0x000004 != 0 {
                pos += 4;
            }
            for _ in 0..count {
                if flags & 0x000100 != 0 {
                    pos += 4;
                }
                let sz = if flags & 0x000200 != 0 {
                    if pos + 4 > pl.len() {
                        break;
                    }
                    let s = u32::from_be_bytes(pl[pos..pos + 4].try_into().unwrap()) as u64;
                    pos += 4;
                    s
                } else {
                    default_size
                };
                if flags & 0x000400 != 0 {
                    pos += 4;
                }
                if flags & 0x000800 != 0 {
                    pos += 4;
                }
                let cur = cursor.unwrap_or(0);
                if cur < 0 || (cur as u64) + sz > file_size as u64 {
                    return Err(Error::new(format!(
                        "packet offset out of bounds: offset={cur} size={sz}"
                    )));
                }
                packets.push(PacketLocation {
                    index: pkt_index,
                    offset: cur as u64,
                    size: sz,
                });
                cursor = Some(cur + sz as i64);
                pkt_index += 1;
            }
        }
    }
    Ok(packets)
}

/// Parse sample offsets and sizes from fragmented MP4 moof/trun boxes.
fn parse_fmp4_packets(
    data: &[u8],
    moov_span: (usize, usize),
    target_track_id: Option<u32>,
) -> Result<Vec<PacketLocation>> {
    let trex_sizes = trex_default_sizes(data, moov_span);
    let top_boxes = iter_boxes(data, 0, data.len())?;
    let mut packets = Vec::new();
    for (idx_b, box_) in top_boxes.iter().enumerate() {
        if box_.kind != *b"moof" {
            continue;
        }
        let moof_bytes = &data[box_.start..box_.end()];
        packets.extend(packets_from_moof(
            moof_bytes,
            box_.start,
            &trex_sizes,
            target_track_id,
            next_mdat_payload_start(&top_boxes, idx_b),
            data.len(),
            packets.len() as u32,
        )?);
    }
    Ok(packets)
}

/// Parse ALAC codec config and all packet locations from an MP4 or fMP4 buffer.
pub fn parse_alac_packets(data: &[u8]) -> Result<(AlacConfig, String, Vec<PacketLocation>)> {
    let (cfg, track_id, moov_span, stbl_span) = find_alac_track(data)?;
    let fmp4_packets = parse_fmp4_packets(data, moov_span, track_id)?;
    if !fmp4_packets.is_empty() {
        return Ok((cfg, "fmp4".to_string(), fmp4_packets));
    }
    let mp4_packets = parse_stbl_packets(data, stbl_span.0, stbl_span.1)?;
    Ok((cfg, "mp4".to_string(), mp4_packets))
}

// ---------------------------------------------------------------------------
// Pure-Rust bit-exact ALAC packet decoder (mono/stereo, 16/24-bit)
// ---------------------------------------------------------------------------

/// Big-endian bit reader over a packet buffer.
#[derive(Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Read `n` unsigned bits (n <= 64). Mirrors hiro `_BitReader.read`.
    pub fn read(&mut self, n: u32) -> u64 {
        if n == 0 {
            return 0;
        }
        debug_assert!(n <= 64);
        let byte_idx = self.pos >> 3;
        let bit_off = self.pos & 7;
        let need_bytes = (bit_off + n as usize + 7) >> 3;
        let end = std::cmp::min(byte_idx + need_bytes, self.data.len());
        let mut chunk: u128 = 0;
        for i in byte_idx..end {
            chunk = (chunk << 8) | self.data[i] as u128;
        }
        self.pos += n as usize;
        let shift = need_bytes * 8 - bit_off - n as usize;
        let mask = if n >= 64 { u128::MAX } else { (1u128 << n) - 1 };
        ((chunk >> shift) & mask) as u64
    }

    pub fn read_signed(&mut self, n: u32) -> i64 {
        let v = self.read(n);
        if n >= 64 {
            return v as i64;
        }
        let threshold = 1i64 << (n - 1);
        if v as i64 >= threshold {
            v as i64 - (1i64 << n)
        } else {
            v as i64
        }
    }

    /// Count up to `max_ones` consecutive set bits starting at the cursor.
    pub fn count_leading_ones(&mut self, max_ones: u32) -> u32 {
        let mut c = 0u32;
        let total = self.data.len() * 8;
        while c < max_ones && self.pos < total {
            let bit = (self.data[self.pos >> 3] >> (7 - (self.pos & 7))) & 1;
            self.pos += 1;
            if bit == 1 {
                c += 1;
            } else {
                break;
            }
        }
        c
    }

    pub fn pos(&self) -> usize {
        self.pos
    }
}

fn decode_scalar(br: &mut BitReader, k: u32, bps: u32) -> u64 {
    let q = br.count_leading_ones(9);
    if q > 8 {
        return br.read(bps);
    }
    if k == 0 {
        return 0;
    }
    if k == 1 {
        return q as u64;
    }
    let mut b = br.read(k - 1);
    if b > 0 {
        b = ((b << 1) | br.read(1)) - 1;
    }
    q as u64 * ((1u64 << k) - 1) + b
}

/// Rice-decode `num_samples` residuals with adaptive history (ALAC 4.5.5).
pub fn decode_rice_block(
    br: &mut BitReader,
    num_samples: usize,
    bps: u32,
    rice_mod: u64,
    kb: u32,
    history_init: u64,
) -> Vec<i64> {
    let mut out = vec![0i64; num_samples];
    let mut history: i64 = history_init as i64;
    let mut sign_mod: i64 = 0;
    let rice_mod_i = rice_mod as i64;
    let mut i = 0usize;
    while i < num_samples {
        // k = ((history >> 9) + 3).bit_length() - 1
        let mut k = bit_length_i64(arith_shr(history, 9) + 3) - 1;
        if k < 0 {
            k = 0;
        }
        if k > kb as i64 {
            k = kb as i64;
        }
        let coded = decode_scalar(br, k as u32, bps);
        let val = coded as i64 + sign_mod;
        sign_mod = 0;
        let s = if (val & 1) != 0 {
            -((val + 1) >> 1)
        } else {
            val >> 1
        };
        out[i] = sign_extend(s, bps);
        if coded > 0xFFFF {
            history = 0xFFFF;
        } else {
            history += val * rice_mod_i - arith_shr(history * rice_mod_i, 9);
        }
        i += 1;
        if history < 128 && i < num_samples {
            let clz = if history > 0 {
                32 - bit_length_i64(history)
            } else {
                32
            };
            let mut k_z = clz - 24 + arith_shr(history + 16, 6);
            if k_z > kb as i64 {
                k_z = kb as i64;
            } else if k_z < 0 {
                k_z = 0;
            }
            let mut zrun = decode_scalar(br, k_z as u32, 16);
            if zrun > (num_samples - i) as u64 {
                zrun = (num_samples - i) as u64;
            }
            i += zrun as usize;
            if zrun < 0xFFFF {
                sign_mod = 1;
            }
            history = 0;
        }
    }
    out
}

fn lpc_unpredict(err: &[i64], bps: u32, order: u32, qshift: u32, coefs: &[i64]) -> Vec<i64> {
    let n = err.len();
    if n == 0 {
        return Vec::new();
    }
    if order == 0 {
        return err.to_vec();
    }
    let mut out = vec![0i64; n];
    out[0] = err[0];
    let order_us = order as usize;
    if order == 31 {
        for i in 1..n {
            out[i] = sign_extend(out[i - 1] + err[i], bps);
        }
        return out;
    }
    let mut c = coefs.to_vec();
    for i in 1..std::cmp::min(order_us + 1, n) {
        out[i] = sign_extend(out[i - 1] + err[i], bps);
    }
    let half = if qshift > 0 { 1i64 << (qshift - 1) } else { 0 };
    for i in (order_us + 1)..n {
        let val0 = out[i - order_us - 1];
        let mut pred = half;
        for j in 0..order_us {
            pred += (out[i - 1 - j] - val0) * c[j];
        }
        pred = arith_shr(pred, qshift as u64);
        let mut ev = err[i];
        out[i] = sign_extend(val0 + pred + ev, bps);
        if ev != 0 {
            let err_sgn = if ev > 0 { 1 } else { -1 };
            for j in 0..order_us {
                let d = val0 - out[i - order_us + j];
                if d == 0 {
                    continue;
                }
                let d_sgn = if d > 0 { 1 } else { -1 };
                c[order_us - 1 - j] -= err_sgn * d_sgn;
                let val = d * d_sgn * err_sgn;
                ev -= arith_shr(val, qshift as u64) * (j as i64 + 1);
                if ev * err_sgn <= 0 {
                    break;
                }
            }
        }
    }
    out
}

/// Decode one ALAC packet body (compressed or escape) into signed PCM channel lists.
fn decode_payload(br: &mut BitReader, cfg: &AlacConfig) -> Result<(Vec<i64>, Vec<i64>)> {
    let tag = br.read(3);
    if (cfg.channels == 2 && tag != 1) || (cfg.channels == 1 && tag != 0) {
        return Err(Error::new(format!(
            "unsupported ALAC channel element tag {tag} for channels {}",
            cfg.channels
        )));
    }
    let _inst = br.read(4);
    let _unused = br.read(12);
    let has_size = br.read(1);
    let extra_bytes = br.read(2);
    let is_uncompressed = br.read(1);
    let n = if has_size != 0 {
        br.read(32)
    } else {
        cfg.frame_length
    };
    let bits = cfg.bit_depth;
    let channels = cfg.channels;
    let n_us = n as usize;

    if is_uncompressed != 0 {
        if channels == 2 {
            let mut left = vec![0i64; n_us];
            let mut right = vec![0i64; n_us];
            for i in 0..n_us {
                left[i] = br.read_signed(bits);
                right[i] = br.read_signed(bits);
            }
            return Ok((left, right));
        }
        let mut mono = vec![0i64; n_us];
        for i in 0..n_us {
            mono[i] = br.read_signed(bits);
        }
        return Ok((mono, Vec::new()));
    }

    let extra_bits = (extra_bytes * 8) as u32;
    // The two interlacing bytes are present for every ALAC element (mono SCE too).
    let mix_bits = br.read(8);
    let mix_res = br.read(8);
    let bps = bits - extra_bits + (if channels == 2 { 1 } else { 0 });
    let mut preds: Vec<(u32, u32, u32, Vec<i64>)> = Vec::new();
    for _ in 0..channels {
        let pt = br.read(4);
        let qs = br.read(4);
        let rm = br.read(3);
        let od = br.read(5);
        let mut cs = Vec::new();
        for _ in 0..od {
            cs.push(br.read_signed(16));
        }
        preds.push((pt as u32, qs as u32, rm as u32, cs));
    }
    let mut extra: Option<Vec<Vec<i64>>> = None;
    if extra_bits > 0 {
        let mut ex = vec![vec![0i64; n_us]; channels as usize];
        for i in 0..n_us {
            for ch in 0..channels as usize {
                ex[ch][i] = br.read(extra_bits) as i64;
            }
        }
        extra = Some(ex);
    }
    let mut ch_data: Vec<Vec<i64>> = Vec::new();
    for (_pt, qs, rm, cs) in preds.into_iter() {
        let rice_mod = ((rm as u64 * cfg.pb as u64) / 4) as u64;
        let err = decode_rice_block(br, n_us, bps, rice_mod, cfg.kb, cfg.mb as u64);
        ch_data.push(lpc_unpredict(&err, bps, cs.len() as u32, qs, &cs));
    }
    if channels == 2 {
        let u_ch = ch_data[0].clone();
        let v_ch = ch_data[1].clone();
        let mut left = vec![0i64; n_us];
        let mut right = vec![0i64; n_us];
        if mix_res != 0 {
            for i in 0..n_us {
                let r_val = u_ch[i] - arith_shr(v_ch[i] * mix_res as i64, mix_bits);
                let l_val = r_val + v_ch[i];
                left[i] = sign_extend(l_val, bits - extra_bits);
                right[i] = sign_extend(r_val, bits - extra_bits);
            }
        } else {
            for i in 0..n_us {
                left[i] = sign_extend(u_ch[i], bits - extra_bits);
                right[i] = sign_extend(v_ch[i], bits - extra_bits);
            }
        }
        if let Some(extra) = &extra {
            for i in 0..n_us {
                left[i] = (left[i] << extra_bits) | extra[0][i];
                right[i] = (right[i] << extra_bits) | extra[1][i];
            }
        }
        return Ok((left, right));
    }
    let mut mono = ch_data.into_iter().next().unwrap_or_default();
    if let Some(extra) = &extra {
        for i in 0..n_us {
            mono[i] = (mono[i] << extra_bits) | extra[0][i];
        }
    }
    Ok((mono, Vec::new()))
}

/// Decode one packet and return the PCM plus the bit offset of the trailing END tag.
pub fn decode_packet_bits(pkt: &[u8], cfg: &AlacConfig) -> Result<(Vec<i64>, Vec<i64>, usize)> {
    let mut br = BitReader::new(pkt);
    let (left, right) = decode_payload(&mut br, cfg)?;
    Ok((left, right, br.pos()))
}

/// Decode one mono or stereo ALAC packet (compressed or escape) to signed PCM lists.
pub fn decode_alac_packet(pkt: &[u8], cfg: &AlacConfig) -> Result<(Vec<i64>, Vec<i64>)> {
    let (left, right, _end_bit) = decode_packet_bits(pkt, cfg)?;
    Ok((left, right))
}

/// Extract raw last sample (L, R) and surviving bit anchors for stereo 16/24-bit.
fn extract_last_sample_and_anchors(
    pkt: &[u8],
    cfg: &AlacConfig,
    rest_bits: i64,
) -> (Option<i64>, Option<i64>, Option<(i64, i64)>, Option<u32>) {
    if rest_bits < 3 || pkt.len() < 8 {
        return (None, None, None, None);
    }
    let tail_window = u64_from_be(&pkt[pkt.len() - 8..]);
    if cfg.channels == 2 && cfg.bit_depth == 16 && rest_bits == 9 {
        let r_raw = sign_extend(((tail_window >> 9) & 0xFFFF) as i64, 16);
        let l_raw = sign_extend(((tail_window >> 25) & 0xFFFF) as i64, 16);
        let l_base = sign_extend(((tail_window >> 25) & 0xFF80) as i64, 16);
        return (Some(l_raw), Some(r_raw), Some((l_base, l_base + 127)), None);
    }
    if cfg.channels == 2 && cfg.bit_depth == 24 && rest_bits == 9 {
        let r_raw = sign_extend(((tail_window >> 9) & 0xFFFFFF) as i64, 24);
        let l_raw = sign_extend(((tail_window >> 33) & 0xFFFFFF) as i64, 24);
        let r_sign = ((tail_window >> 32) & 1) as u32;
        return (Some(l_raw), Some(r_raw), None, Some(r_sign));
    }
    if cfg.channels == 1 && (cfg.bit_depth == 16 || cfg.bit_depth == 24) {
        let mask = (1u64 << cfg.bit_depth) - 1;
        let l_raw = sign_extend(((tail_window >> rest_bits) & mask) as i64, cfg.bit_depth);
        return (Some(l_raw), None, None, None);
    }
    (None, None, None, None)
}

// ---------------------------------------------------------------------------
// Packaging metadata (mvhd creation time + udta/swre packager)
// ---------------------------------------------------------------------------

fn is_non_ascii_packed_iso639(b0: u8, b1: u8) -> bool {
    if (0x20..=0x7E).contains(&b0) && (0x20..=0x7E).contains(&b1) {
        return false;
    }
    let val = ((b0 as u16) << 8) | b1 as u16;
    if val & 0x8000 != 0 {
        return false;
    }
    let c1 = (val >> 10) & 0x1F;
    let c2 = (val >> 5) & 0x1F;
    let c3 = val & 0x1F;
    (1..=26).contains(&c1) && (1..=26).contains(&c2) && (1..=26).contains(&c3)
}

fn decode_swre_payload(payload: &[u8]) -> String {
    if payload.is_empty() {
        return String::new();
    }
    let text: &[u8] = if payload.len() >= 6 && payload[0..4] == [0, 0, 0, 0] {
        &payload[6..]
    } else if payload.len() >= 2 && is_non_ascii_packed_iso639(payload[0], payload[1]) {
        &payload[2..]
    } else {
        payload
    };
    let text = match text.iter().position(|&b| b == 0) {
        Some(nul) => &text[..nul],
        None => text,
    };
    match std::str::from_utf8(text) {
        Ok(s) => s.trim().to_string(),
        Err(_) => String::new(),
    }
}

/// Howard Hinnant's civil_from_days: days since 1970-01-01 -> (y, m, d).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Format Unix seconds as `%Y-%m-%dT%H:%M:%SZ` (UTC).
fn unix_secs_to_iso8601(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, hh, mm, ss)
}

fn parse_mvhd_creation_time(payload: &[u8]) -> String {
    if payload.len() < 8 {
        return String::new();
    }
    let version = payload[0];
    let secs: i64 = if version == 0 {
        u32::from_be_bytes(payload[4..8].try_into().unwrap()) as i64
    } else if version == 1 {
        if payload.len() < 12 {
            return String::new();
        }
        u64::from_be_bytes(payload[4..12].try_into().unwrap()) as i64
    } else {
        return String::new();
    };
    if secs == 0 || secs > i64::MAX {
        return String::new();
    }
    // secs is seconds since 1904-01-01; convert to Unix then format.
    let unix = secs.wrapping_sub(MAC_EPOCH_UNIX_OFFSET);
    unix_secs_to_iso8601(unix)
}

/// Parse `mvhd` creation time and `udta/swre` packager string from a raw `moov`.
pub fn extract_package_info(moov_bytes: &[u8]) -> AlacPackageInfo {
    let top = match iter_boxes(moov_bytes, 0, moov_bytes.len()) {
        Ok(t) => t,
        Err(_) => return AlacPackageInfo::default(),
    };
    if top.len() != 1 || top[0].kind != *b"moov" {
        return AlacPackageInfo::default();
    }
    let moov_payload = top[0].payload_start();
    let moov_end = top[0].end();
    let mut packaged_at = String::new();
    let mut packager = String::new();
    let children = match iter_boxes(moov_bytes, moov_payload, moov_end) {
        Ok(c) => c,
        Err(_) => return AlacPackageInfo::default(),
    };
    for c in children {
        if c.kind == *b"mvhd" && packaged_at.is_empty() {
            packaged_at = parse_mvhd_creation_time(&moov_bytes[c.payload_start()..c.end()]);
        } else if c.kind == *b"udta" && packager.is_empty() {
            let Ok(udta_children) = iter_boxes(moov_bytes, c.payload_start(), c.end()) else {
                continue;
            };
            for u in udta_children {
                if u.kind == *b"swre" {
                    let sw = decode_swre_payload(&moov_bytes[u.payload_start()..u.end()]);
                    if !sw.is_empty() {
                        packager = sw;
                        break;
                    }
                }
            }
        }
    }
    AlacPackageInfo { packaged_at, packager }
}

fn extract_moov_bytes(data: &[u8]) -> Vec<u8> {
    if let Ok(boxes) = iter_boxes(data, 0, data.len()) {
        for box_ in boxes {
            if box_.kind == *b"moov" {
                return data[box_.start..box_.end()].to_vec();
            }
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// AlacBroken tag formatting
// ---------------------------------------------------------------------------

fn sanitize_alac_tag_value(value: &str) -> String {
    let text = value.trim();
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            ';' | '=' | '\r' | '\n' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out.trim().to_string()
}

/// Which scan/repair result a tag is formatted from.
pub enum AlacBrokenRef<'a> {
    Scan(&'a ScanResult),
    Repair(&'a RepairReport),
}

/// Options for [`format_alac_broken_tag`] (mirrors hiro keyword args).
pub struct BrokenTagOptions<'a> {
    pub end_tag_repaired: Option<bool>,
    pub concealed: Option<bool>,
    /// Unix seconds (UTC) for the `checked=` field; formatted as ISO-8601.
    pub checked_at_unix: Option<i64>,
    pub by: &'a str,
}

impl<'a> Default for BrokenTagOptions<'a> {
    fn default() -> Self {
        Self {
            end_tag_repaired: None,
            concealed: None,
            checked_at_unix: None,
            by: "hiro",
        }
    }
}

/// Format an AMDL/am-hook-compatible `AlacBroken` diagnostic tag string.
///
/// Returns `""` for clean tracks (no damaged or repaired frames). Frame indices
/// in `bad=` are 0-based with frame-start timestamps in seconds to 3 decimals.
pub fn format_alac_broken_tag(
    input: Option<AlacBrokenRef<'_>>,
    opts: &BrokenTagOptions<'_>,
) -> String {
    let result = match input {
        None => return String::new(),
        Some(r) => r,
    };

    // Normalize into shared fields.
    let (
        config,
        total_frames,
        escape_frames,
        packaged_at,
        packager,
        damaged_frames,
        total_affected,
        end_tag_repaired,
        concealed,
        fallback_indices,
    ) = match result {
        AlacBrokenRef::Repair(report) => {
            let damaged = report.damaged_frames.clone();
            let mut total_affected = report.damaged_count.max(damaged.len() as u32);
            if total_affected == 0 && report.repaired_count == 0 {
                return String::new();
            }
            total_affected = total_affected.max(report.repaired_count);
            let end_tag_repaired = opts
                .end_tag_repaired
                .unwrap_or(report.repaired_count > 0);
            let concealed = opts.concealed.unwrap_or(
                report.records.iter().any(|rec| rec.method != "end_tag_only"),
            );
            let fallback_indices: Vec<(u32, &'static str)> = if damaged.is_empty() && !report.records.is_empty() {
                report
                    .records
                    .iter()
                    .map(|rec| (rec.frame_index, ALAC_VERDICT_NO_END))
                    .collect()
            } else {
                Vec::new()
            };
            (
                report.config,
                report.total_frames,
                report.escape_frames,
                report.packaged_at.clone(),
                report.packager.clone(),
                damaged,
                total_affected,
                end_tag_repaired,
                concealed,
                fallback_indices,
            )
        }
        AlacBrokenRef::Scan(scan) => {
            let damaged = scan.damaged_frames.clone();
            let total_affected = damaged.len() as u32;
            if total_affected == 0 {
                return String::new();
            }
            let end_tag_repaired = opts.end_tag_repaired.unwrap_or(false);
            let concealed = opts.concealed.unwrap_or(false);
            (
                scan.config,
                scan.total_frames,
                scan.escape_frames,
                scan.packaged_at.clone(),
                scan.packager.clone(),
                damaged,
                total_affected,
                end_tag_repaired,
                concealed,
                Vec::new(),
            )
        }
    };

    let hidden = damaged_frames
        .iter()
        .filter(|f| f.verdict() == ALAC_VERDICT_HIDDEN)
        .count() as u32;
    let oversize = damaged_frames
        .iter()
        .filter(|f| f.verdict() == ALAC_VERDICT_OVERSIZE)
        .count() as u32;
    let no_end = total_affected.saturating_sub(hidden).saturating_sub(oversize);

    let spf = if config.frame_length > 0 { config.frame_length } else { 4096 };
    let bit_depth = config.bit_depth;
    let sample_rate = config.sample_rate;

    let frame_entries: Vec<(u32, &'static str)> = if !damaged_frames.is_empty() {
        damaged_frames
            .iter()
            .map(|f| (f.frame_index, f.verdict()))
            .collect()
    } else {
        fallback_indices
    };
    let mut bad_parts: Vec<String> = Vec::new();
    for &(frame0, verdict) in frame_entries.iter().take(MAX_ALAC_BROKEN_FRAMES) {
        if (frame0 as i64) < 0 {
            continue;
        }
        if sample_rate > 0 {
            let sec = (frame0 as f64 * spf as f64) / sample_rate as f64;
            bad_parts.push(format!("#{frame0}@{sec:.3}:{verdict}"));
        } else {
            bad_parts.push(format!("#{frame0}:{verdict}"));
        }
    }
    let mut bad = bad_parts.join(",");
    if !bad.is_empty() && (total_affected as usize) > bad_parts.len() {
        bad.push_str(",\u{2026}");
    }

    let mut fields: Vec<String> = Vec::new();
    fn add(fields: &mut Vec<String>, key: &str, val: String) {
        if !val.is_empty() {
            fields.push(format!("{key}={val}"));
        }
    }
    add(&mut fields, "result", "damaged".to_string());
    add(&mut fields, "noEnd", no_end.to_string());
    add(&mut fields, "hidden", hidden.to_string());
    add(&mut fields, "oversize", oversize.to_string());
    if total_frames > 0 {
        add(&mut fields, "frames", total_frames.to_string());
    }
    if escape_frames > 0 {
        add(&mut fields, "escapes", escape_frames.to_string());
    }
    if bit_depth > 0 && sample_rate > 0 {
        add(&mut fields, "format", format!("{bit_depth}/{sample_rate}"));
    }
    add(&mut fields, "bad", bad);
    add(&mut fields, "packaged", packaged_at.trim().to_string());
    add(&mut fields, "packager", sanitize_alac_tag_value(&packager));
    add(
        &mut fields,
        "endTagRepair",
        if end_tag_repaired { "on" } else { "off" }.to_string(),
    );
    if concealed {
        add(&mut fields, "conceal", "on".to_string());
    }
    if let Some(unix) = opts.checked_at_unix {
        add(&mut fields, "checked", unix_secs_to_iso8601(unix));
    }
    add(&mut fields, "by", sanitize_alac_tag_value(opts.by));
    fields.join("; ")
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

fn file_size(fp: &mut std::fs::File) -> Result<u64> {
    fp.seek(SeekFrom::End(0))
        .map_err(|e| Error::new(format!("seek end: {e}")))
}

fn read_span(fp: &mut std::fs::File, offset: u64, size: u64) -> Result<Vec<u8>> {
    fp.seek(SeekFrom::Start(offset))
        .map_err(|e| Error::new(format!("seek {offset}: {e}")))?;
    let mut buf = vec![0u8; size as usize];
    fp.read_exact(&mut buf)
        .map_err(|e| Error::new(format!("unexpected EOF while reading box: {e}")))?;
    Ok(buf)
}

/// Top-level boxes of an open file without loading payloads:
/// (kind, start, size, header_size).
fn iter_file_boxes(fp: &mut std::fs::File, file_size: u64) -> Result<Vec<([u8; 4], u64, u64, u64)>> {
    let mut out = Vec::new();
    let mut offset = 0u64;
    while offset + 8 <= file_size {
        fp.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::new(format!("seek {offset}: {e}")))?;
        let mut buf = [0u8; 16];
        fp.read_exact(&mut buf)
            .map_err(|e| Error::new(format!("read header: {e}")))?;
        let raw_size = u32::from_be_bytes(buf[0..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = buf[4..8].try_into().unwrap();
        let mut size = raw_size;
        let mut header = 8u64;
        if size == 1 {
            size = u64::from_be_bytes(buf[8..16].try_into().unwrap());
            header = 16;
        } else if size == 0 {
            size = file_size - offset;
        }
        if size < header || offset + size > file_size {
            return Err(Error::new(format!(
                "malformed box {}: offset={offset} size={size}",
                String::from_utf8_lossy(&kind)
            )));
        }
        out.push((kind, offset, size, header));
        offset += size;
    }
    Ok(out)
}

/// Resolve ALAC codec config, packet table, and packaging metadata via bounded reads.
fn stream_layout(
    fp: &mut std::fs::File,
    file_size: u64,
) -> Result<(AlacConfig, String, Vec<PacketLocation>, AlacPackageInfo)> {
    let top = iter_file_boxes(fp, file_size)?;
    let moov_box = top.iter().find(|b| b.0 == *b"moov");
    let moov_box = moov_box.ok_or_else(|| Error::new("no moov box found in ALAC container"))?;
    if moov_box.2 > MAX_MOOV_BYTES {
        return Err(Error::new(format!(
            "moov box exceeds the bounded ALAC scan limit: size={} limit={}",
            moov_box.2, MAX_MOOV_BYTES
        )));
    }
    let moov_bytes = read_span(fp, moov_box.1, moov_box.2)?;
    let pkg = extract_package_info(&moov_bytes);
    // find_alac_track works on the moov bytes as a standalone buffer; moov_span
    // there is relative to moov_bytes. Packet parsing needs absolute offsets, so
    // re-derive config/track/stbl from moov_bytes and read moof boxes from file.
    let (cfg, track_id, _moov_span, stbl_span) = find_alac_track(&moov_bytes)?;
    let trex_sizes = trex_default_sizes_in_moov(&moov_bytes);
    let mut packets: Vec<PacketLocation> = Vec::new();
    for (idx_b, box_) in top.iter().enumerate() {
        if box_.0 != *b"moof" {
            continue;
        }
        let moof_bytes = read_span(fp, box_.1, box_.2)?;
        packets.extend(packets_from_moof(
            &moof_bytes,
            box_.1 as usize,
            &trex_sizes,
            track_id,
            next_mdat_payload_start_file(&top, idx_b),
            file_size as usize,
            packets.len() as u32,
        )?);
    }
    if !packets.is_empty() {
        return Ok((cfg, "fmp4".to_string(), packets, pkg));
    }
    // Classic MP4: parse stbl from moov_bytes (stco/co64 offsets are file-absolute).
    let mp4_packets = parse_stbl_packets(&moov_bytes, stbl_span.0, stbl_span.1)?;
    Ok((cfg, "mp4".to_string(), mp4_packets, pkg))
}

fn trex_default_sizes_in_moov(moov_bytes: &[u8]) -> HashMap<u32, u64> {
    // moov_bytes is the moov box; iterate its children directly.
    let mut sizes = HashMap::new();
    let Ok(boxes) = iter_boxes(moov_bytes, 0, moov_bytes.len()) else {
        return sizes;
    };
    // The first (and only) top-level box is moov; iterate its payload children.
    for top in boxes {
        if top.kind != *b"moov" {
            continue;
        }
        let Ok(children) = iter_boxes(moov_bytes, top.payload_start(), top.end()) else {
            continue;
        };
        for child in children {
            if child.kind != *b"mvex" {
                continue;
            }
            let Ok(subs) = iter_boxes(moov_bytes, child.payload_start(), child.end()) else {
                continue;
            };
            for sub in subs {
                if sub.kind != *b"trex" {
                    continue;
                }
                let pl = &moov_bytes[sub.payload_start()..sub.end()];
                if pl.len() >= 20 {
                    let track_id = u32::from_be_bytes(pl[4..8].try_into().unwrap());
                    let default_size = u32::from_be_bytes(pl[16..20].try_into().unwrap()) as u64;
                    sizes.insert(track_id, default_size);
                }
            }
        }
    }
    sizes
}

fn next_mdat_payload_start_file(top: &[(  [u8; 4], u64, u64, u64)], moof_index: usize) -> Option<usize> {
    for j in (moof_index + 1)..top.len() {
        if top[j].0 == *b"mdat" {
            return Some((top[j].1 + top[j].3) as usize);
        }
        if top[j].0 == *b"moof" {
            return None;
        }
    }
    None
}

fn scan_packets(
    cfg: &AlacConfig,
    container_kind: &str,
    packets: &[PacketLocation],
    mut read_packet: impl FnMut(&PacketLocation) -> Result<Vec<u8>>,
    package_info: Option<&AlacPackageInfo>,
) -> Result<ScanResult> {
    let mut escape_frames = 0u32;
    let mut damaged = Vec::new();
    for loc in packets {
        let pkt = read_packet(loc)?;
        let ok = match escape_frame_ok(&pkt, cfg.frame_length, cfg.channels as u64, cfg.bit_depth as u64) {
            Some(v) => v,
            None => continue,
        };
        escape_frames += 1;
        let tail4 = if pkt.len() >= 4 { pkt[pkt.len() - 4..].to_vec() } else { pkt.to_vec() };
        let tail4_le32 = if tail4.len() == 4 {
            u32::from_le_bytes([tail4[0], tail4[1], tail4[2], tail4[3]])
        } else {
            0
        };
        let chunk_match = is_chunk_size_signature(&tail4, Some(cfg.bit_depth));
        if ok && !chunk_match {
            continue;
        }
        let (sample_count, rest_bits, _tail_val) =
            escape_tail_bits(&pkt, cfg.frame_length, cfg.channels as u64, cfg.bit_depth as u64);
        let has_end_tag = rest_bits >= 3 && ((_tail_val >> (rest_bits as u64 - 3)) & 0b111) == 0b111;
        let invisible = !ok && has_end_tag;
        let (l_raw, r_raw, l_anchor, r_sign) = extract_last_sample_and_anchors(&pkt, cfg, rest_bits);
        damaged.push(DamagedFrame {
            frame_index: loc.index,
            offset: loc.offset,
            size: loc.size,
            bit_depth: cfg.bit_depth,
            channels: cfg.channels,
            sample_rate: cfg.sample_rate,
            sample_count,
            tail4,
            tail4_le32,
            escape_ok: ok,
            chunk_size_match: chunk_match,
            invisible_to_end_check: invisible,
            corrupted_l: l_raw,
            corrupted_r: r_raw,
            l_anchor_range: l_anchor,
            r_sign_bit: r_sign,
        });
    }
    let (packaged_at, packager) = match package_info {
        Some(p) => (p.packaged_at.clone(), p.packager.clone()),
        None => (String::new(), String::new()),
    };
    Ok(ScanResult {
        config: *cfg,
        container_kind: container_kind.to_string(),
        total_frames: packets.len() as u32,
        escape_frames,
        damaged_frames: damaged,
        packaged_at,
        packager,
    })
}

/// Scan an ALAC MP4/fMP4 byte stream and report all damaged escape frames.
pub fn scan_alac_bytes(data: &[u8]) -> Result<ScanResult> {
    let (cfg, container_kind, packets) = parse_alac_packets(data)?;
    let pkg = extract_package_info(&extract_moov_bytes(data));
    scan_packets(
        &cfg,
        &container_kind,
        &packets,
        |loc| {
            let start = loc.offset as usize;
            let end = start + loc.size as usize;
            if end > data.len() {
                return Err(Error::new("packet offset out of bounds"));
            }
            Ok(data[start..end].to_vec())
        },
        Some(&pkg),
    )
}

/// Scan an ALAC MP4/fMP4 file using bounded reads (one packet at a time).
pub fn scan_alac_file(path: &Path) -> Result<ScanResult> {
    let mut fp = std::fs::File::open(path)
        .map_err(|e| Error::new(format!("open {}: {e}", path.display())))?;
    let size = file_size(&mut fp)?;
    let (cfg, container_kind, packets, pkg) = stream_layout(&mut fp, size)?;
    scan_packets(
        &cfg,
        &container_kind,
        &packets,
        |loc| read_span(&mut fp, loc.offset, loc.size),
        Some(&pkg),
    )
}

// ---------------------------------------------------------------------------
// Linear algebra & bilateral VAR(p) constrained sample solver
// ---------------------------------------------------------------------------

fn solve_linear_system(matrix: &[Vec<f64>], rhs: &[f64]) -> Vec<f64> {
    let n = rhs.len();
    let mut aug: Vec<Vec<f64>> = matrix
        .iter()
        .map(|row| {
            let mut r = row.clone();
            r.push(0.0);
            r
        })
        .collect();
    for i in 0..n {
        aug[i][n] = rhs[i];
    }
    for col in 0..n {
        let mut piv = col;
        let mut best = aug[col][col].abs();
        for r in (col + 1)..n {
            if aug[r][col].abs() > best {
                best = aug[r][col].abs();
                piv = r;
            }
        }
        if best < 1e-12 {
            continue;
        }
        if piv != col {
            aug.swap(col, piv);
        }
        let div = aug[col][col];
        for j in col..=n {
            aug[col][j] /= div;
        }
        for r in 0..n {
            if r == col {
                continue;
            }
            let factor = aug[r][col];
            if factor != 0.0 {
                for j in col..=n {
                    aug[r][j] -= factor * aug[col][j];
                }
            }
        }
    }
    (0..n).map(|i| aug[i][n]).collect()
}

fn local_correlation(left: &[i64], right: &[i64], t: usize, half_window: usize) -> f64 {
    let lo = t.saturating_sub(half_window);
    let hi = std::cmp::min(left.len(), t + half_window + 1);
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for i in lo..hi {
        if i == t {
            continue;
        }
        xs.push(left[i] as f64);
        ys.push(right[i] as f64);
    }
    if xs.len() < 2 {
        return 0.0;
    }
    let mx = xs.iter().sum::<f64>() / xs.len() as f64;
    let my = ys.iter().sum::<f64>() / ys.len() as f64;
    let cov: f64 = xs.iter().zip(ys.iter()).map(|(x, y)| (x - mx) * (y - my)).sum();
    let vx: f64 = xs.iter().map(|x| (x - mx) * (x - mx)).sum();
    let vy: f64 = ys.iter().map(|y| (y - my) * (y - my)).sum();
    if vx <= 0.0 || vy <= 0.0 {
        return 0.0;
    }
    cov / (vx * vy).sqrt()
}

#[allow(clippy::too_many_arguments)]
fn fit_bilateral_var2_quadratic(
    left: &[i64],
    right: &[i64],
    t: usize,
    order: u32,
    half_window: u32,
    reg: f64,
) -> (f64, f64, f64, f64, f64) {
    let n_total = left.len();
    let mut lo = std::cmp::max(order as usize, t.saturating_sub(half_window as usize));
    let mut hi = std::cmp::min(n_total.saturating_sub(1), t + half_window as usize);
    let mut clean_n: Vec<usize> = (lo..=hi)
        .filter(|&n| !(n as i64 - order as i64 <= t as i64 && t as i64 <= n as i64))
        .collect();
    // Adapt order downward if context is very short.
    let mut p = order as i64;
    let mut order_u = order;
    while p > 2 && clean_n.len() < (4 * p) as usize {
        p /= 2;
        order_u = p as u32;
        lo = std::cmp::max(order_u as usize, t.saturating_sub(half_window as usize));
        hi = std::cmp::min(n_total.saturating_sub(1), t + half_window as usize);
        clean_n = (lo..=hi)
            .filter(|&n| !(n as i64 - p <= t as i64 && t as i64 <= n as i64))
            .collect();
    }
    if clean_n.len() < 4 {
        let l_est = 0.5
            * (left[std::cmp::max(0, t.saturating_sub(1)) as usize]
                + left[std::cmp::min(n_total - 1, t + 1) as usize]) as f64;
        let r_est = 0.5
            * (right[std::cmp::max(0, t.saturating_sub(1)) as usize]
                + right[std::cmp::min(n_total - 1, t + 1) as usize]) as f64;
        return (1.0, 0.0, 1.0, -l_est, -r_est);
    }
    let p_us = order_u as usize;
    let d = 2 * p_us;
    let mut xtx = vec![vec![0.0f64; d]; d];
    let mut xtyl = vec![0.0f64; d];
    let mut xtyr = vec![0.0f64; d];
    for &n in &clean_n {
        let mut row = vec![0.0f64; d];
        for k in 0..p_us {
            let idx = n - 1 - k;
            row[2 * k] = left[idx] as f64;
            row[2 * k + 1] = right[idx] as f64;
        }
        let yl = left[n] as f64;
        let yr = right[n] as f64;
        for i in 0..d {
            let ri = row[i];
            xtyl[i] += ri * yl;
            xtyr[i] += ri * yr;
            for j in i..d {
                xtx[i][j] += ri * row[j];
            }
        }
    }
    for i in 0..d {
        for j in 0..i {
            xtx[i][j] = xtx[j][i];
        }
    }
    let diag_avg: f64 = (0..d).map(|i| xtx[i][i]).sum::<f64>() / d as f64;
    let lam = reg * diag_avg.max(1.0);
    for i in 0..d {
        xtx[i][i] += lam;
    }
    let wl = solve_linear_system(&xtx, &xtyl);
    let wr = solve_linear_system(&xtx, &xtyr);

    // Estimate 2x2 residual covariance Sigma.
    let mut s_ll = 0.0f64;
    let mut s_lr = 0.0f64;
    let mut s_rr = 0.0f64;
    for &n in &clean_n {
        let mut pl = 0.0f64;
        let mut pr = 0.0f64;
        for k in 0..p_us {
            let idx = n - 1 - k;
            let lk = left[idx] as f64;
            let rk = right[idx] as f64;
            pl += wl[2 * k] * lk + wl[2 * k + 1] * rk;
            pr += wr[2 * k] * lk + wr[2 * k + 1] * rk;
        }
        let el = left[n] as f64 - pl;
        let er = right[n] as f64 - pr;
        s_ll += el * el;
        s_lr += el * er;
        s_rr += er * er;
    }
    let dof = std::cmp::max(1, clean_n.len().saturating_sub(d)) as f64;
    s_ll /= dof;
    s_lr /= dof;
    s_rr /= dof;
    let eps = 1e-6 * (s_ll + s_rr).max(1.0);
    s_ll += eps;
    s_rr += eps;
    let det = s_ll * s_rr - s_lr * s_lr;
    let (inv00, inv01, inv11) = if det <= 1e-18 {
        (1.0, 0.0, 1.0)
    } else {
        (s_rr / det, -s_lr / det, s_ll / det)
    };

    let mut h00 = 0.0f64;
    let mut h01 = 0.0f64;
    let mut h11 = 0.0f64;
    let mut g0 = 0.0f64;
    let mut g1 = 0.0f64;
    for j in 0..=p_us {
        if t + j >= n_total || (t + j) < p_us {
            continue;
        }
        let mut rl = if j == 0 { 0.0 } else { left[t + j] as f64 };
        let mut rr = if j == 0 { 0.0 } else { right[t + j] as f64 };
        for k in 0..p_us {
            let idx = (t + j) as i64 - 1 - k as i64;
            if idx < 0 || idx as usize == t {
                continue;
            }
            let lk = left[idx as usize] as f64;
            let rk = right[idx as usize] as f64;
            rl -= wl[2 * k] * lk + wl[2 * k + 1] * rk;
            rr -= wr[2 * k] * lk + wr[2 * k + 1] * rk;
        }
        let (c00, c01, c10, c11) = if j == 0 {
            (1.0, 0.0, 0.0, 1.0)
        } else {
            (
                -wl[2 * (j - 1)],
                -wl[2 * (j - 1) + 1],
                -wr[2 * (j - 1)],
                -wr[2 * (j - 1) + 1],
            )
        };
        let t00 = c00 * inv00 + c10 * inv01;
        let t01 = c00 * inv01 + c10 * inv11;
        let t10 = c01 * inv00 + c11 * inv01;
        let t11 = c01 * inv01 + c11 * inv11;
        h00 += t00 * c00 + t01 * c10;
        h01 += t00 * c01 + t01 * c11;
        h11 += t10 * c01 + t11 * c11;
        g0 += t00 * rl + t01 * rr;
        g1 += t10 * rl + t11 * rr;
    }
    if h00 <= 0.0 || h11 <= 0.0 {
        let l_est = 0.5
            * (left[std::cmp::max(0, t.saturating_sub(1)) as usize]
                + left[std::cmp::min(n_total - 1, t + 1) as usize]) as f64;
        let r_est = 0.5
            * (right[std::cmp::max(0, t.saturating_sub(1)) as usize]
                + right[std::cmp::min(n_total - 1, t + 1) as usize]) as f64;
        return (1.0, 0.0, 1.0, -l_est, -r_est);
    }
    (h00, h01, h11, g0, g1)
}

fn eval_quad(h00: f64, h01: f64, h11: f64, g0: f64, g1: f64, xl: i64, xr: i64) -> f64 {
    let xl = xl as f64;
    let xr = xr as f64;
    h00 * xl * xl + 2.0 * h01 * xl * xr + h11 * xr * xr + 2.0 * g0 * xl + 2.0 * g1 * xr
}

/// Recover 16-bit stereo last sample via L-anchored constrained search + bilateral VAR.
#[allow(clippy::type_complexity)]
pub fn recover_16bit_stereo_sample(
    left_ctx: &[i64],
    right_ctx: &[i64],
    target_index: usize,
    l_anchor_range: (i64, i64),
    order: u32,
    half_window: u32,
    r_search_radius: u32,
) -> (i64, i64, i64, f64, f64) {
    let (h00, h01, h11, g0, g1) =
        fit_bilateral_var2_quadratic(left_ctx, right_ctx, target_index, order, half_window, 1e-4);
    let (lo_l, hi_l) = l_anchor_range;
    let lo_r: i64 = -32768;
    let hi_r: i64 = 32767;
    let mut best_cost = f64::INFINITY;
    let mut best_l = lo_l;
    let mut best_r = 0i64;
    let mut evaluated = 0i64;
    for xl in lo_l..=hi_l {
        let r_center = (-(h01 * xl as f64 + g1) / h11).round() as i64;
        let r_lo = std::cmp::max(lo_r, r_center - r_search_radius as i64);
        let r_hi = std::cmp::min(hi_r, r_center + r_search_radius as i64);
        for xr in r_lo..=r_hi {
            let cost = eval_quad(h00, h01, h11, g0, g1, xl, xr);
            evaluated += 1;
            if cost < best_cost {
                best_cost = cost;
                best_l = xl;
                best_r = xr;
            }
        }
    }
    let cost_corrupted =
        eval_quad(h00, h01, h11, g0, g1, left_ctx[target_index], right_ctx[target_index]);
    (best_l, best_r, evaluated, cost_corrupted, best_cost)
}

/// Recover 24-bit stereo last R sample using exact surviving L + R sign bit + bilateral VAR.
#[allow(clippy::type_complexity)]
pub fn recover_24bit_stereo_sample(
    left_ctx: &[i64],
    right_ctx: &[i64],
    target_index: usize,
    exact_l: i64,
    r_sign_bit: u32,
    order: u32,
    half_window: u32,
) -> (i64, i64, i64, f64, f64) {
    let (h00, h01, h11, g0, g1) =
        fit_bilateral_var2_quadratic(left_ctx, right_ctx, target_index, order, half_window, 1e-4);
    let (lo_r, hi_r): (i64, i64) = if r_sign_bit != 0 {
        (-8388608, -1)
    } else {
        (0, 8388607)
    };
    let r_opt = -(h01 * exact_l as f64 + g1) / h11;
    let r_center = std::cmp::max(lo_r, std::cmp::min(hi_r, r_opt.round() as i64));
    let mut best_cost = f64::INFINITY;
    let mut best_r = r_center;
    let mut evaluated = 0i64;
    let scan_lo = std::cmp::max(lo_r, r_center - 2);
    let scan_hi = std::cmp::min(hi_r, r_center + 2);
    for xr in scan_lo..=scan_hi {
        let cost = eval_quad(h00, h01, h11, g0, g1, exact_l, xr);
        evaluated += 1;
        if cost < best_cost {
            best_cost = cost;
            best_r = xr;
        }
    }
    let cost_corrupted = eval_quad(h00, h01, h11, g0, g1, exact_l, right_ctx[target_index]);
    (exact_l, best_r, evaluated, cost_corrupted, best_cost)
}

// ---------------------------------------------------------------------------
// Repair
// ---------------------------------------------------------------------------

/// Write recovered last sample and valid END(111) + zero padding into an escape packet.
fn patch_escape_packet_tail(
    pkt: &[u8],
    cfg: &AlacConfig,
    repaired_l: i64,
    repaired_r: Option<i64>,
) -> Result<Vec<u8>> {
    let (sample_count, rest_bits, _tail_val) =
        escape_tail_bits(pkt, cfg.frame_length, cfg.channels as u64, cfg.bit_depth as u64);
    let _ = sample_count;
    if rest_bits < 3 || pkt.len() < 8 {
        return Err(Error::new(format!(
            "escape packet too short to patch tail: size={} rest_bits={}",
            pkt.len(),
            rest_bits
        )));
    }
    let mut out = pkt.to_vec();
    let rest_bits_u = rest_bits as u64;
    if cfg.channels == 2 && cfg.bit_depth == 16 && rest_bits == 9 {
        let repaired_r = repaired_r.ok_or_else(|| Error::new("stereo 16-bit repair requires both L and R samples"))?;
        let l_u16 = (repaired_l & 0xFFFF) as u32;
        let r_u16 = (repaired_r & 0xFFFF) as u32;
        let n = out.len();
        out[n - 4] = (((l_u16 & 0x7F) << 1) | ((r_u16 >> 15) & 1)) as u8;
        out[n - 3] = ((r_u16 >> 7) & 0xFF) as u8;
        out[n - 2] = (((r_u16 & 0x7F) << 1) | 0x01) as u8;
        out[n - 1] = 0xC0;
    } else if cfg.channels == 2 && cfg.bit_depth == 24 && rest_bits == 9 {
        let r_u24 = (repaired_r.unwrap_or(0) & 0xFFFFFF) as u32;
        let n = out.len();
        out[n - 4] = ((r_u24 >> 15) & 0xFF) as u8;
        out[n - 3] = ((r_u24 >> 7) & 0xFF) as u8;
        out[n - 2] = (((r_u24 & 0x7F) << 1) | 0x01) as u8;
        out[n - 1] = 0xC0;
    } else {
        // Generic fallback: restore strict END=111 + zero padding bits only.
        let need_bytes = ((rest_bits_u + 7) / 8) as usize;
        if need_bytes > 8 {
            return Err(Error::new("escape tail too long for generic patch"));
        }
        let tail_mask = (1u64 << rest_bits_u) - 1;
        let valid_tail = 0b111u64 << (rest_bits_u - 3);
        let start = out.len() - need_bytes;
        let mut val = u64_from_be(&out[start..]);
        val = (val & !tail_mask) | valid_tail;
        let be = val.to_be_bytes();
        out[start..].copy_from_slice(&be[8 - need_bytes..]);
    }
    let patched = out.clone();
    if escape_frame_ok(&patched, cfg.frame_length, cfg.channels as u64, cfg.bit_depth as u64) != Some(true) {
        return Err(Error::new("patched escape frame failed strict escape_frame_ok self-check"));
    }
    Ok(patched)
}

#[allow(clippy::too_many_arguments)]
fn repair_escape_frames(
    cfg: &AlacConfig,
    packets: &[PacketLocation],
    scan: &ScanResult,
    mut read_packet: impl FnMut(&PacketLocation) -> Result<Vec<u8>>,
    params: &RepairParams,
) -> Result<(Vec<FrameRepairRecord>, Vec<(usize, Vec<u8>)>)> {
    let mut records = Vec::new();
    let mut patches: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut decoded_cache: HashMap<usize, (Vec<i64>, Vec<i64>)> = HashMap::new();

    for dmg in &scan.damaged_frames {
        let idx = dmg.frame_index as usize;
        let loc = packets[idx];
        let pkt = read_packet(&loc)?;
        let (cur_l, cur_r) = if let Some(cached) = decoded_cache.get(&idx) {
            cached.clone()
        } else {
            let pcm = decode_alac_packet(&pkt, cfg)?;
            decoded_cache.insert(idx, pcm.clone());
            pcm
        };
        let (nxt_l, nxt_r) = if idx + 1 < packets.len() {
            if let Some(cached) = decoded_cache.get(&(idx + 1)) {
                cached.clone()
            } else {
                let nloc = packets[idx + 1];
                let npkt = read_packet(&nloc)?;
                let pcm = decode_alac_packet(&npkt, cfg)?;
                decoded_cache.insert(idx + 1, pcm.clone());
                pcm
            }
        } else {
            (Vec::new(), Vec::new())
        };

        // Assemble local bilateral context centered on the damaged last sample.
        let left_slice_start = std::cmp::max(
            0,
            cur_l.len().saturating_sub(params.half_window as usize + params.order as usize + 4),
        );
        let right_slice_end = std::cmp::min(nxt_l.len(), params.half_window as usize + params.order as usize + 4);
        let mut ctx_l = cur_l[left_slice_start..].to_vec();
        ctx_l.extend_from_slice(&nxt_l[..right_slice_end]);
        let mut ctx_r = cur_r[left_slice_start..].to_vec();
        ctx_r.extend_from_slice(&nxt_r[..right_slice_end]);
        let target_pos = cur_l.len() - 1 - left_slice_start;
        let corr = if cfg.channels == 2 {
            local_correlation(&ctx_l, &ctx_r, target_pos, 64)
        } else {
            0.0
        };

        let (rep_l, rep_r, n_eval, c_before, c_after, method, patched);
        if cfg.channels == 2
            && cfg.bit_depth == 16
            && dmg.l_anchor_range.is_some()
        {
            let (l, r, ne, cb, ca) = recover_16bit_stereo_sample(
                &ctx_l,
                &ctx_r,
                target_pos,
                dmg.l_anchor_range.unwrap(),
                params.order,
                params.half_window,
                params.r_search_radius,
            );
            (rep_l, rep_r, n_eval, c_before, c_after, method, patched) = (
                Some(l),
                Some(r),
                ne,
                cb,
                ca,
                "16bit_anchored_bruteforce_var2",
                patch_escape_packet_tail(&pkt, cfg, l, Some(r))?,
            );
        } else if cfg.channels == 2
            && cfg.bit_depth == 24
            && dmg.r_sign_bit.is_some()
            && dmg.corrupted_l.is_some()
        {
            let (l, r, ne, cb, ca) = recover_24bit_stereo_sample(
                &ctx_l,
                &ctx_r,
                target_pos,
                dmg.corrupted_l.unwrap(),
                dmg.r_sign_bit.unwrap(),
                params.order,
                params.half_window,
            );
            (rep_l, rep_r, n_eval, c_before, c_after, method, patched) = (
                Some(l),
                Some(r),
                ne,
                cb,
                ca,
                "24bit_var2_ar_interpolation",
                patch_escape_packet_tail(&pkt, cfg, l, Some(r))?,
            );
        } else {
            let rep_l_val = dmg.corrupted_l.unwrap_or(0);
            (rep_l, rep_r, n_eval, c_before, c_after, method, patched) = (
                Some(rep_l_val),
                dmg.corrupted_r,
                0,
                0.0,
                0.0,
                "end_tag_only",
                patch_escape_packet_tail(&pkt, cfg, rep_l_val, dmg.corrupted_r)?,
            );
        }

        let new_tail4 = if patched.len() >= 4 {
            patched[patched.len() - 4..].to_vec()
        } else {
            patched.clone()
        };
        records.push(FrameRepairRecord {
            frame_index: dmg.frame_index,
            offset: loc.offset,
            size: loc.size,
            bit_depth: cfg.bit_depth,
            method,
            bit_perfect: false,
            corrupted_l: dmg.corrupted_l.unwrap_or(0),
            corrupted_r: dmg.corrupted_r,
            repaired_l: rep_l.unwrap_or(0),
            repaired_r: rep_r,
            old_tail4: dmg.tail4.clone(),
            new_tail4,
            channel_correlation: corr,
            candidates_evaluated: n_eval,
            cost_before: c_before,
            cost_after: c_after,
            elapsed_ms: 0.0,
        });
        patches.push((idx, patched));
    }
    Ok((records, patches))
}

/// Detect and repair damaged ALAC escape frames in an MP4/fMP4 byte buffer.
pub fn repair_alac_bytes(data: &[u8], params: &RepairParams) -> Result<(Vec<u8>, RepairReport)> {
    let (cfg, container_kind, packets) = parse_alac_packets(data)?;
    let scan = scan_alac_bytes(data)?;
    if scan.damaged_frames.is_empty() {
        return Ok((
            data.to_vec(),
            RepairReport {
                config: cfg,
                container_kind,
                total_frames: scan.total_frames,
                escape_frames: scan.escape_frames,
                damaged_count: 0,
                repaired_count: 0,
                records: Vec::new(),
                damaged_frames: Vec::new(),
                packaged_at: scan.packaged_at,
                packager: scan.packager,
            },
        ));
    }
    let (records, patches) = repair_escape_frames(&cfg, &packets, &scan, |loc| {
        let start = loc.offset as usize;
        let end = start + loc.size as usize;
        if end > data.len() {
            return Err(Error::new("packet offset out of bounds"));
        }
        Ok(data[start..end].to_vec())
    }, params)?;
    let mut out = data.to_vec();
    for (idx, patched) in patches {
        let loc = packets[idx];
        let start = loc.offset as usize;
        out[start..start + patched.len()].copy_from_slice(&patched);
    }
    Ok((
        out,
        RepairReport {
            config: cfg,
            container_kind,
            total_frames: scan.total_frames,
            escape_frames: scan.escape_frames,
            damaged_count: scan.damaged_frames.len() as u32,
            repaired_count: records.len() as u32,
            records,
            damaged_frames: scan.damaged_frames,
            packaged_at: scan.packaged_at,
            packager: scan.packager,
        },
    ))
}

/// Repair damaged ALAC escape frames in `src` and write to `dst` (or in place).
pub fn repair_alac_file(
    src: &Path,
    dst: Option<&Path>,
    params: &RepairParams,
) -> Result<RepairReport> {
    let dst_path = dst.unwrap_or(src);
    if dst_path != src {
        copy_file(src, dst_path)?;
    }
    let mut fp = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dst_path)
        .map_err(|e| Error::new(format!("open {}: {e}", dst_path.display())))?;
    let size = file_size(&mut fp)?;
    let (cfg, container_kind, packets, pkg) = stream_layout(&mut fp, size)?;
    let scan = scan_packets(
        &cfg,
        &container_kind,
        &packets,
        |loc| read_span(&mut fp, loc.offset, loc.size),
        Some(&pkg),
    )?;
    let (records, patches) = repair_escape_frames(
        &cfg,
        &packets,
        &scan,
        |loc| read_span(&mut fp, loc.offset, loc.size),
        params,
    )?;
    // Stage minimal byte-range patches, then write them back.
    let mut pending: Vec<(u64, Vec<u8>)> = Vec::new();
    for (idx, patched) in &patches {
        let loc = packets[*idx];
        let old = read_span(&mut fp, loc.offset, loc.size)?;
        let limit = std::cmp::min(old.len(), patched.len());
        let mut first = 0usize;
        while first < limit && old[first] == patched[first] {
            first += 1;
        }
        if first == patched.len() {
            continue;
        }
        let mut last = patched.len();
        while last > first && old[last - 1] == patched[last - 1] {
            last -= 1;
        }
        pending.push((loc.offset + first as u64, patched[first..last].to_vec()));
    }
    for (offset, bytes) in pending {
        fp.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::new(format!("seek {offset}: {e}")))?;
        fp.write_all(&bytes)
            .map_err(|e| Error::new(format!("write patch: {e}")))?;
    }
    fp.flush().map_err(|e| Error::new(format!("flush: {e}")))?;
    fp.sync_all().map_err(|e| Error::new(format!("fsync: {e}")))?;
    Ok(RepairReport {
        config: cfg,
        container_kind,
        total_frames: scan.total_frames,
        escape_frames: scan.escape_frames,
        damaged_count: scan.damaged_frames.len() as u32,
        repaired_count: records.len() as u32,
        records,
        damaged_frames: scan.damaged_frames,
        packaged_at: pkg.packaged_at,
        packager: pkg.packager,
    })
}

fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::copy(src, dst)
        .map_err(|e| Error::new(format!("copy {} -> {}: {e}", src.display(), dst.display())))?;
    Ok(())
}