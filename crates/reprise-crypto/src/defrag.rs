//! Fragmented MP4 -> progressive M4A/MP4 conversion.
//!
//! Rust port of hiro/defrag.py (AGPL-3.0, reimplemented). Rebuilds sample
//! tables from moof/trun, drops mvex and encryption sample groups, cleans and
//! collapses sample entries, normalizes ALAC headers, rewrites ftyp for audio,
//! resolves edit lists, and emits canonical faststart output with optional
//! metadata and free padding.

use std::path::Path;

use crate::error::{Error, Result};
use crate::media::{iter_boxes, BmffBox};
use crate::mp4::{pack_box, upsert_moov_metadata, TrackMetadata};

pub const FASTSTART_FREE_PADDING_BYTES: usize = 16 * 1024;
const MAX_MDAT_PAYLOAD: u64 = 0x7FFF_FF00;
const MAX_SINGLE_SAMPLE: u64 = 0xFFFF_FFFF - 16;
const MIN_FREE_BOX_BYTES: usize = 8;
const U32_MAX: u64 = 0xFFFF_FFFF;
const I32_MIN: i64 = -(1 << 31);
const I32_MAX: i64 = (1 << 31) - 1;
const ENCRYPTION_GROUPING_TYPES: [[u8; 4]; 2] = [*b"seig", *b"seam"];
const FRAGMENTED_MAJOR_BRANDS: [[u8; 4]; 5] =
    [*b"iso5", *b"iso6", *b"cmfc", *b"dash", *b"hlsf"];
const SAMPLE_ENTRY_DROP_CHILDREN: [[u8; 4]; 3] = [*b"sinf", *b"free", *b"pssh"];
const NO_BOX: [u8; 4] = [0; 4];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    pub(crate) kind: [u8; 4],
    pub(crate) start: usize,
    pub(crate) payload: usize,
    pub(crate) end: usize,
}

impl From<BmffBox> for Span {
    fn from(b: BmffBox) -> Self {
        Span {
            kind: b.kind,
            start: b.start,
            payload: b.start + b.header_size,
            end: b.start + b.size,
        }
    }
}

fn full_box(kind: &[u8], version: u8, flags: u32, payload: &[u8]) -> Result<Vec<u8>> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.extend_from_slice(&(((version as u32) << 24) | (flags & 0xFF_FFFF)).to_be_bytes());
    body.extend_from_slice(payload);
    pack_box(kind, &body)
}

pub(crate) fn read_uint(data: &[u8], offset: usize, width: usize) -> Option<u64> {
    let slice = data.get(offset..offset + width)?;
    let mut value = 0u64;
    for &byte in slice {
        value = (value << 8) | byte as u64;
    }
    Some(value)
}

fn read_int(data: &[u8], offset: usize, width: usize) -> Option<i64> {
    let raw = read_uint(data, offset, width)?;
    let bits = width * 8;
    if bits == 64 {
        Some(raw as i64)
    } else {
        let sign = 1u64 << (bits - 1);
        if raw & sign != 0 {
            Some((raw as i64) - (1i64 << bits))
        } else {
            Some(raw as i64)
        }
    }
}

fn get_uint(data: &[u8], offset: usize, width: usize) -> Result<u64> {
    read_uint(data, offset, width)
        .ok_or_else(|| Error::new(format!("truncated box payload at offset {offset} width {width}")))
}

pub(crate) fn children(data: &[u8]) -> Vec<Span> {
    let Ok(top) = iter_boxes(data, 0, data.len()) else {
        return Vec::new();
    };
    let Some(root) = top.into_iter().next() else {
        return Vec::new();
    };
    match iter_boxes(data, root.payload_start(), root.end()) {
        Ok(list) => list.into_iter().map(Span::from).collect(),
        Err(_) => Vec::new(),
    }
}

pub(crate) fn find_child(data: &[u8], kind: &[u8; 4]) -> Option<Span> {
    children(data).into_iter().find(|s| s.kind == *kind)
}

/// Rewrite the `duration` field of an `mvhd` box in place (32- or 64-bit variant).
pub(crate) fn patch_mvhd_duration(box_bytes: &[u8], duration: u64) -> Result<Vec<u8>> {
    let mut data = box_bytes.to_vec();
    let top = iter_boxes(&data, 0, data.len())?;
    let Some(root) = top.into_iter().next() else {
        return Ok(box_bytes.to_vec());
    };
    let payload_start = root.payload_start();
    let version = data[payload_start];
    if version == 1 {
        if payload_start + 32 > data.len() {
            return Err(Error::new("truncated mvhd box"));
        }
        data[payload_start + 24..payload_start + 32]
            .copy_from_slice(&duration.to_be_bytes());
    } else {
        if payload_start + 20 > data.len() {
            return Err(Error::new("truncated mvhd box"));
        }
        data[payload_start + 16..payload_start + 20]
            .copy_from_slice(&(duration as u32).to_be_bytes());
    }
    Ok(data)
}

fn child_bytes(data: &[u8], span: Span) -> &[u8] {
    &data[span.start..span.end]
}

fn boxes_fill_exactly(data: &[u8], start: usize, end: usize) -> bool {
    if start + 8 > end {
        return false;
    }
    let mut offset = start;
    let mut count = 0usize;
    while offset + 8 <= end {
        let size = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as u64;
        let mut header = 8usize;
        let size = if size == 1 {
            if offset + 16 > end {
                return false;
            }
            header = 16;
            u64::from_be_bytes(data[offset + 8..offset + 16].try_into().unwrap())
        } else if size == 0 {
            return false;
        } else {
            size
        };
        if size < header as u64 || offset as u64 + size > end as u64 {
            return false;
        }
        if !data[offset + 4..offset + 8]
            .iter()
            .all(|&b| (0x20..=0x7E).contains(&b))
        {
            return false;
        }
        count += 1;
        offset += size as usize;
    }
    offset == end && count > 0
}

fn sample_entry_child_start(data: &[u8], kind: [u8; 4], payload: usize, end: usize) -> usize {
    let candidates: &[usize] = if kind == *b"encv" || kind == *b"avc1" {
        &[78, 8]
    } else {
        &[28, 44, 64, 8]
    };
    for &skip in candidates {
        let pos = payload + skip;
        if pos + 8 > end {
            continue;
        }
        if boxes_fill_exactly(data, pos, end) {
            return pos;
        }
    }
    if payload + 8 < end {
        for pos in (payload + 8)..end.saturating_sub(7) {
            if boxes_fill_exactly(data, pos, end) {
                return pos;
            }
        }
    }
    payload + if kind == *b"encv" || kind == *b"avc1" { 78 } else { 28 }
}

fn mul_div_round(val: u64, num: u64, den: u64) -> u64 {
    if den == 0 || num == den {
        return val;
    }
    ((val as u128 * num as u128 + (den / 2) as u128) / den as u128) as u64
}

// ---------------------------------------------------------------------------
// Track/box utilities
// ---------------------------------------------------------------------------

pub fn trak_track_id(trak: &[u8]) -> u32 {
    let Some(span) = find_child(trak, b"tkhd") else {
        return 0;
    };
    let payload = &trak[span.payload..span.end];
    let version = payload[0];
    let off = if version == 1 { 20 } else { 12 };
    read_uint(payload, off, 4).unwrap_or(0) as u32
}

fn trak_mdhd_payload(trak: &[u8]) -> Option<&[u8]> {
    let mdia_span = find_child(trak, b"mdia")?;
    let mdia = &trak[mdia_span.start..mdia_span.end];
    let mdhd_span = find_child(mdia, b"mdhd")?;
    Some(&mdia[mdhd_span.payload..mdhd_span.end])
}

pub fn trak_handler_type(trak: &[u8]) -> [u8; 4] {
    let Some(mdia_span) = find_child(trak, b"mdia") else {
        return NO_BOX;
    };
    let mdia = &trak[mdia_span.start..mdia_span.end];
    let Some(hdlr_span) = find_child(mdia, b"hdlr") else {
        return NO_BOX;
    };
    let payload = &mdia[hdlr_span.payload..hdlr_span.end];
    if payload.len() < 12 {
        return NO_BOX;
    }
    payload[8..12].try_into().unwrap()
}

pub fn trak_timescale(trak: &[u8]) -> u64 {
    let Some(payload) = trak_mdhd_payload(trak) else {
        return 0;
    };
    if payload.is_empty() {
        return 0;
    }
    let version = payload[0];
    let off = if version == 1 { 20 } else { 12 };
    read_uint(payload, off, 4).unwrap_or(0)
}

pub fn parse_mvhd(moov: &[u8]) -> Result<(u64, u64)> {
    let Some(span) = find_child(moov, b"mvhd") else {
        return Err(Error::new("moov has no mvhd"));
    };
    let payload = &moov[span.payload..span.end];
    let version = payload[0];
    if version == 1 {
        Ok((
            get_uint(payload, 20, 4)?,
            get_uint(payload, 24, 8)?,
        ))
    } else {
        Ok((
            get_uint(payload, 12, 4)?,
            get_uint(payload, 16, 4)?,
        ))
    }
}

pub fn parse_trex_defaults(moov: &[u8]) -> Vec<(u32, u32, u64, u64, u32)> {
    let mut defaults = Vec::new();
    let Some(span) = find_child(moov, b"mvex") else {
        return defaults;
    };
    let mvex = &moov[span.start..span.end];
    for child in children(mvex) {
        if child.kind != *b"trex" {
            continue;
        }
        let payload = &mvex[child.payload..child.end];
        if payload.len() < 24 {
            continue;
        }
        let track_id = read_uint(payload, 4, 4).unwrap_or(0) as u32;
        let desc_index = read_uint(payload, 8, 4).unwrap_or(0) as u32;
        let duration = read_uint(payload, 12, 4).unwrap_or(0);
        let size = read_uint(payload, 16, 4).unwrap_or(0);
        let flags = read_uint(payload, 20, 4).unwrap_or(0) as u32;
        defaults.push((track_id, desc_index, duration, size, flags));
    }
    defaults
}

fn trex_lookup(
    defaults: &[(u32, u32, u64, u64, u32)],
    track_id: u32,
) -> (u32, u64, u64, u32) {
    defaults
        .iter()
        .find(|d| d.0 == track_id)
        .map(|d| (d.1, d.2, d.3, d.4))
        .unwrap_or((1, 0, 0, 0))
}

pub fn trak_sample_fallback(trak: &[u8]) -> u64 {
    let Some(mdia_span) = find_child(trak, b"mdia") else {
        return 0;
    };
    let mdia = &trak[mdia_span.start..mdia_span.end];
    let Some(minf_span) = find_child(mdia, b"minf") else {
        return 0;
    };
    let minf = &mdia[minf_span.start..minf_span.end];
    let Some(stbl_span) = find_child(minf, b"stbl") else {
        return 0;
    };
    let stbl = &minf[stbl_span.start..stbl_span.end];
    let Some(stsd_span) = find_child(stbl, b"stsd") else {
        return 0;
    };
    let payload = &stbl[stsd_span.payload..stsd_span.end];
    if payload.len() < 16 {
        return 0;
    }
    let entry_type: [u8; 4] = payload[12..16].try_into().unwrap();
    match &entry_type {
        b"mp4a" | b"enca" => 1024,
        b"ac-3" | b"ec-3" => 1536,
        b"alac" => 4096,
        _ => 0,
    }
}

fn build_progressive_ftyp(orig_ftyp: &[u8], tracks: &[Track]) -> Result<Vec<u8>> {
    let active: Vec<&Track> = {
        let with_samples: Vec<&Track> = tracks.iter().filter(|t| !t.samples.is_empty()).collect();
        if with_samples.is_empty() {
            tracks.iter().collect()
        } else {
            with_samples
        }
    };
    let handlers: Vec<[u8; 4]> = active
        .iter()
        .map(|t| t.handler)
        .filter(|h| *h != NO_BOX)
        .collect();
    if !handlers.is_empty() && handlers.iter().all(|h| *h == *b"soun") {
        return pack_box(b"ftyp", b"M4A \0\0\0\0M4A isomiso2");
    }
    let top = iter_boxes(orig_ftyp, 0, orig_ftyp.len()).unwrap_or_default();
    if let Some(first) = top.first() {
        let payload_start = first.payload_start();
        let payload_end = first.end();
        if payload_end - payload_start >= 4 {
            let major: [u8; 4] = orig_ftyp[payload_start..payload_start + 4].try_into().unwrap();
            if FRAGMENTED_MAJOR_BRANDS.contains(&major) {
                return pack_box(b"ftyp", b"mp42\0\0\0\0mp42isomiso2");
            }
        }
    }
    Ok(orig_ftyp.to_vec())
}

// ---------------------------------------------------------------------------
// Header patching / edit lists / sample-entry cleaning
// ---------------------------------------------------------------------------

fn patch_mvhd(box_bytes: &[u8], timescale: u64, duration: u64, min_next_track_id: u32) -> Result<Vec<u8>> {
    let top = iter_boxes(box_bytes, 0, box_bytes.len()).unwrap_or_default();
    let Some(root) = top.first().copied() else {
        return Ok(box_bytes.to_vec());
    };
    let payload = &box_bytes[root.payload_start()..root.end()];
    if payload.len() < 24 {
        return Ok(box_bytes.to_vec());
    }
    let version = payload[0];
    let flags = read_uint(payload, 1, 3).unwrap_or(0) as u32;
    let (creation, modification, mut tail): (u64, u64, Vec<u8>) = if version == 1 {
        if payload.len() < 112 {
            return Ok(box_bytes.to_vec());
        }
        (read_uint(payload, 4, 8).unwrap_or(0), read_uint(payload, 12, 8).unwrap_or(0), payload[32..].to_vec())
    } else {
        if payload.len() < 100 {
            return Ok(box_bytes.to_vec());
        }
        (read_uint(payload, 4, 4).unwrap_or(0), read_uint(payload, 8, 4).unwrap_or(0), payload[20..].to_vec())
    };
    if tail.len() >= 80 {
        if read_uint(&tail, 0, 4) == Some(0) {
            tail[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        }
        if read_uint(&tail, 4, 2) == Some(0) {
            tail[4..6].copy_from_slice(&0x0100u16.to_be_bytes());
        }
        let len = tail.len();
        let next_tid = read_uint(&tail, len - 4, 4).unwrap_or(0);
        if next_tid < min_next_track_id as u64 {
            tail[len - 4..].copy_from_slice(&min_next_track_id.to_be_bytes());
        }
    }
    let use64 = creation > U32_MAX || modification > U32_MAX || duration > U32_MAX;
    let mut head = Vec::new();
    if use64 {
        head.extend_from_slice(&creation.to_be_bytes());
        head.extend_from_slice(&modification.to_be_bytes());
        head.extend_from_slice(&(timescale as u32).to_be_bytes());
        head.extend_from_slice(&duration.to_be_bytes());
        head.extend_from_slice(&tail);
        full_box(b"mvhd", 1, flags, &head)
    } else {
        head.extend_from_slice(&(creation as u32).to_be_bytes());
        head.extend_from_slice(&(modification as u32).to_be_bytes());
        head.extend_from_slice(&(timescale as u32).to_be_bytes());
        head.extend_from_slice(&(duration as u32).to_be_bytes());
        head.extend_from_slice(&tail);
        full_box(b"mvhd", 0, flags, &head)
    }
}

fn patch_tkhd(box_bytes: &[u8], duration: u64, is_audio: bool) -> Result<Vec<u8>> {
    let top = iter_boxes(box_bytes, 0, box_bytes.len()).unwrap_or_default();
    let Some(root) = top.first().copied() else {
        return Ok(box_bytes.to_vec());
    };
    let payload = &box_bytes[root.payload_start()..root.end()];
    if payload.len() < 24 {
        return Ok(box_bytes.to_vec());
    }
    let version = payload[0];
    let (creation, modification, track_id, reserved, mut tail): (u64, u64, u64, Vec<u8>, Vec<u8>) =
        if version == 1 {
            if payload.len() < 96 {
                return Ok(box_bytes.to_vec());
            }
            (
                read_uint(payload, 4, 8).unwrap_or(0),
                read_uint(payload, 12, 8).unwrap_or(0),
                read_uint(payload, 20, 4).unwrap_or(0),
                payload[24..28].to_vec(),
                payload[36..].to_vec(),
            )
        } else {
            if payload.len() < 84 {
                return Ok(box_bytes.to_vec());
            }
            (
                read_uint(payload, 4, 4).unwrap_or(0),
                read_uint(payload, 8, 4).unwrap_or(0),
                read_uint(payload, 12, 4).unwrap_or(0),
                payload[16..20].to_vec(),
                payload[24..].to_vec(),
            )
        };
    let flags = 0x0000_0003u32;
    if is_audio && tail.len() >= 14 && read_uint(&tail, 12, 2) == Some(0) {
        tail[12..14].copy_from_slice(&0x0100u16.to_be_bytes());
    }
    let use64 = creation > U32_MAX || modification > U32_MAX || duration > U32_MAX;
    let mut head = Vec::new();
    if use64 {
        head.extend_from_slice(&creation.to_be_bytes());
        head.extend_from_slice(&modification.to_be_bytes());
        head.extend_from_slice(&(track_id as u32).to_be_bytes());
        head.extend_from_slice(&reserved);
        head.extend_from_slice(&duration.to_be_bytes());
        head.extend_from_slice(&tail);
        full_box(b"tkhd", 1, flags, &head)
    } else {
        head.extend_from_slice(&(creation as u32).to_be_bytes());
        head.extend_from_slice(&(modification as u32).to_be_bytes());
        head.extend_from_slice(&(track_id as u32).to_be_bytes());
        head.extend_from_slice(&reserved);
        head.extend_from_slice(&(duration as u32).to_be_bytes());
        head.extend_from_slice(&tail);
        full_box(b"tkhd", 0, flags, &head)
    }
}

fn patch_mdhd(box_bytes: &[u8], duration: u64) -> Result<Vec<u8>> {
    let top = iter_boxes(box_bytes, 0, box_bytes.len()).unwrap_or_default();
    let Some(root) = top.first().copied() else {
        return Ok(box_bytes.to_vec());
    };
    let payload = &box_bytes[root.payload_start()..root.end()];
    if payload.len() < 24 {
        return Ok(box_bytes.to_vec());
    }
    let version = payload[0];
    let flags = read_uint(payload, 1, 3).unwrap_or(0) as u32;
    let (creation, modification, timescale, tail): (u64, u64, u64, &[u8]) = if version == 1 {
        if payload.len() < 36 {
            return Ok(box_bytes.to_vec());
        }
        (
            read_uint(payload, 4, 8).unwrap_or(0),
            read_uint(payload, 12, 8).unwrap_or(0),
            read_uint(payload, 20, 4).unwrap_or(0),
            &payload[32..],
        )
    } else {
        (
            read_uint(payload, 4, 4).unwrap_or(0),
            read_uint(payload, 8, 4).unwrap_or(0),
            read_uint(payload, 12, 4).unwrap_or(0),
            &payload[20..],
        )
    };
    let use64 = creation > U32_MAX || modification > U32_MAX || duration > U32_MAX;
    let mut head = Vec::new();
    if use64 {
        head.extend_from_slice(&creation.to_be_bytes());
        head.extend_from_slice(&modification.to_be_bytes());
        head.extend_from_slice(&(timescale as u32).to_be_bytes());
        head.extend_from_slice(&duration.to_be_bytes());
        head.extend_from_slice(tail);
        full_box(b"mdhd", 1, flags, &head)
    } else {
        head.extend_from_slice(&(creation as u32).to_be_bytes());
        head.extend_from_slice(&(modification as u32).to_be_bytes());
        head.extend_from_slice(&(timescale as u32).to_be_bytes());
        head.extend_from_slice(&(duration as u32).to_be_bytes());
        head.extend_from_slice(tail);
        full_box(b"mdhd", 0, flags, &head)
    }
}

type ElstEntry = (u64, i64, i16, i16);

fn parse_elst(edts: &[u8]) -> Option<(u32, Vec<ElstEntry>)> {
    let span = find_child(edts, b"elst")?;
    let payload = &edts[span.payload..span.end];
    if payload.len() < 8 {
        return None;
    }
    let version = payload[0];
    let flags = read_uint(payload, 1, 3)? as u32;
    let count = read_uint(payload, 4, 4)?;
    let mut pos = 8usize;
    let mut entries = Vec::new();
    for _ in 0..count {
        if version == 1 {
            if pos + 20 > payload.len() {
                break;
            }
            let seg_dur = read_uint(payload, pos, 8).unwrap_or(0);
            let media_time = read_int(payload, pos + 8, 8).unwrap_or(0);
            let rate_int = read_int(payload, pos + 16, 2).unwrap_or(0) as i16;
            let rate_frac = read_int(payload, pos + 18, 2).unwrap_or(0) as i16;
            pos += 20;
            entries.push((seg_dur, media_time, rate_int, rate_frac));
        } else {
            if pos + 12 > payload.len() {
                break;
            }
            let seg_dur = read_uint(payload, pos, 4).unwrap_or(0);
            let media_time = read_int(payload, pos + 4, 4).unwrap_or(0);
            let rate_int = read_int(payload, pos + 8, 2).unwrap_or(0) as i16;
            let rate_frac = read_int(payload, pos + 10, 2).unwrap_or(0) as i16;
            pos += 12;
            entries.push((seg_dur, media_time, rate_int, rate_frac));
        }
    }
    Some((flags, entries))
}

fn encode_edts(flags: u32, entries: &[ElstEntry]) -> Result<Vec<u8>> {
    let need_v1 = entries.iter().any(|&(seg_dur, media_time, _, _)| {
        seg_dur > U32_MAX || media_time < I32_MIN || media_time > I32_MAX
    });
    let mut body = (entries.len() as u32).to_be_bytes().to_vec();
    for &(seg_dur, media_time, rate_int, rate_frac) in entries {
        if need_v1 {
            body.extend_from_slice(&seg_dur.to_be_bytes());
            body.extend_from_slice(&media_time.to_be_bytes());
        } else {
            body.extend_from_slice(&(seg_dur as u32).to_be_bytes());
            body.extend_from_slice(&(media_time as i32).to_be_bytes());
        }
        body.extend_from_slice(&rate_int.to_be_bytes());
        body.extend_from_slice(&rate_frac.to_be_bytes());
    }
    let elst = full_box(b"elst", if need_v1 { 1 } else { 0 }, flags, &body)?;
    pack_box(b"edts", &elst)
}

fn resolve_edts(
    trak: &[u8],
    media_duration: u64,
    media_timescale: u64,
    in_movie_timescale: u64,
    out_movie_timescale: u64,
    initial_tfdt: u64,
) -> Result<(Option<Vec<u8>>, Option<u64>)> {
    let edts_span = find_child(trak, b"edts");
    let start_movie_ticks = if initial_tfdt > 0 && media_timescale > 0 && out_movie_timescale > 0 {
        mul_div_round(initial_tfdt, out_movie_timescale, media_timescale)
    } else {
        0
    };
    let media_movie_dur = if media_timescale > 0 && out_movie_timescale > 0 {
        mul_div_round(media_duration, out_movie_timescale, media_timescale)
    } else {
        media_duration
    };
    let Some(edts_span) = edts_span else {
        if start_movie_ticks > 0 {
            let entries = vec![
                (start_movie_ticks, -1, 1, 0),
                (media_movie_dur, 0, 1, 0),
            ];
            return Ok((
                Some(encode_edts(0, &entries)?),
                Some(start_movie_ticks + media_movie_dur),
            ));
        }
        return Ok((None, None));
    };
    let edts = &trak[edts_span.start..edts_span.end];
    let Some((flags, entries)) = parse_elst(edts) else {
        return Ok((Some(edts.to_vec()), None));
    };
    if entries.is_empty() {
        if start_movie_ticks > 0 {
            let synth = vec![
                (start_movie_ticks, -1, 1, 0),
                (media_movie_dur, 0, 1, 0),
            ];
            return Ok((
                Some(encode_edts(flags, &synth)?),
                Some(start_movie_ticks + media_movie_dur),
            ));
        }
        return Ok((Some(edts.to_vec()), None));
    }
    let mut resolved: Vec<ElstEntry> = Vec::new();
    let mut total_edit = 0u64;
    if start_movie_ticks > 0 && entries[0].1 != -1 {
        resolved.push((start_movie_ticks, -1, 1, 0));
        total_edit += start_movie_ticks;
    }
    for &(mut seg_dur, media_time, rate_int, rate_frac) in &entries {
        if media_time >= 0 && seg_dur == 0 {
            let pres_media = media_duration.saturating_sub(media_time as u64);
            seg_dur = if media_timescale > 0 {
                mul_div_round(pres_media, out_movie_timescale, media_timescale)
            } else {
                pres_media
            };
        } else if out_movie_timescale != in_movie_timescale && in_movie_timescale > 0 {
            seg_dur = mul_div_round(seg_dur, out_movie_timescale, in_movie_timescale);
        }
        resolved.push((seg_dur, media_time, rate_int, rate_frac));
        total_edit += seg_dur;
    }
    Ok((Some(encode_edts(flags, &resolved)?), Some(total_edit)))
}

fn normalize_alac_entry_header(entry_payload: &mut [u8], child_start: usize) {
    if entry_payload.len() < 28 || child_start >= entry_payload.len() {
        return;
    }
    let version = read_uint(entry_payload, 8, 2).unwrap_or(0);
    if version == 2 {
        return;
    }
    let mut cookie: Option<Vec<u8>> = None;
    for span in iter_boxes(entry_payload, child_start, entry_payload.len()).unwrap_or_default() {
        let span = Span::from(span);
        if span.kind == *b"alac" {
            cookie = Some(entry_payload[span.payload..span.end].to_vec());
            break;
        }
        if span.kind == *b"wave" {
            let wave = &entry_payload[span.start..span.end];
            for wb in children(wave) {
                if wb.kind == *b"alac" {
                    cookie = Some(wave[wb.payload..wb.end].to_vec());
                    break;
                }
            }
            if cookie.is_some() {
                break;
            }
        }
    }
    let Some(cookie) = cookie else {
        return;
    };
    if cookie.len() < 24 {
        return;
    }
    let off = if cookie.len() >= 28 && read_uint(&cookie, 0, 4) == Some(0) {
        4usize
    } else {
        0usize
    };
    if cookie.len() < off + 24 {
        return;
    }
    let bit_depth = cookie[off + 5];
    let mut sample_rate = read_uint(&cookie, off + 20, 4).unwrap_or(0);
    if bit_depth > 0 {
        entry_payload[18..20].copy_from_slice(&(bit_depth as u16).to_be_bytes());
    }
    if sample_rate > 0 {
        while sample_rate > 0xFFFF {
            sample_rate /= 2;
        }
        entry_payload[24..26].copy_from_slice(&(sample_rate as u16).to_be_bytes());
        entry_payload[26..28].copy_from_slice(&0u16.to_be_bytes());
    }
}

fn clean_sample_entry(entry_bytes: &[u8]) -> Result<Vec<u8>> {
    let top = iter_boxes(entry_bytes, 0, entry_bytes.len()).unwrap_or_default();
    let Some(root) = top.first().copied() else {
        return Ok(entry_bytes.to_vec());
    };
    let bt = root.kind;
    let payload_start = root.payload_start();
    let end = root.end();
    let child_start = sample_entry_child_start(entry_bytes, bt, payload_start, end);
    if child_start >= end || !boxes_fill_exactly(entry_bytes, child_start, end) {
        return Ok(entry_bytes.to_vec());
    }
    let fixed = entry_bytes[payload_start..child_start].to_vec();
    let mut child_buf: Vec<u8> = Vec::new();
    for span in iter_boxes(entry_bytes, child_start, end)? {
        let span = Span::from(span);
        if SAMPLE_ENTRY_DROP_CHILDREN.contains(&span.kind) {
            continue;
        }
        if span.kind == *b"wave" && boxes_fill_exactly(entry_bytes, span.payload, span.end) {
            let wave = &entry_bytes[span.start..span.end];
            let mut wave_kids: Vec<u8> = Vec::new();
            for wb in children(wave) {
                if SAMPLE_ENTRY_DROP_CHILDREN.contains(&wb.kind) {
                    continue;
                }
                wave_kids.extend_from_slice(&wave[wb.start..wb.end]);
            }
            child_buf.extend_from_slice(&pack_box(b"wave", &wave_kids)?);
        } else {
            child_buf.extend_from_slice(&entry_bytes[span.start..span.end]);
        }
    }
    let fixed_len = fixed.len();
    let mut rebuilt = fixed;
    rebuilt.extend_from_slice(&child_buf);
    if bt == *b"alac" {
        normalize_alac_entry_header(&mut rebuilt, fixed_len);
    }
    pack_box(&bt, &rebuilt)
}

fn clean_and_collapse_stsd(stsd: &[u8]) -> Result<(Vec<u8>, bool)> {
    let top = iter_boxes(stsd, 0, stsd.len()).unwrap_or_default();
    let Some(root) = top.first().copied() else {
        return Ok((stsd.to_vec(), false));
    };
    let ps = root.payload_start();
    let end = root.end();
    if ps + 8 > end {
        return Ok((stsd.to_vec(), false));
    }
    let version_flags = stsd[ps..ps + 4].to_vec();
    let raw_entries: Vec<&[u8]> = iter_boxes(stsd, ps + 8, end)?
        .into_iter()
        .map(|b| &stsd[b.start..b.start + b.size])
        .collect();
    if raw_entries.is_empty() {
        return Ok((stsd.to_vec(), false));
    }
    let mut cleaned: Vec<Vec<u8>> = Vec::with_capacity(raw_entries.len());
    for entry in &raw_entries {
        cleaned.push(clean_sample_entry(entry)?);
    }
    let mut collapsed = cleaned.len() == 1;
    if cleaned.len() > 1 && cleaned.iter().all(|e| *e == cleaned[0]) {
        cleaned.truncate(1);
        collapsed = true;
    }
    let mut payload = version_flags;
    payload.extend_from_slice(&(cleaned.len() as u32).to_be_bytes());
    for entry in &cleaned {
        payload.extend_from_slice(entry);
    }
    Ok((pack_box(b"stsd", &payload)?, collapsed))
}

fn is_encryption_sample_group(container: &[u8], span: Span) -> bool {
    if span.kind != *b"sbgp" && span.kind != *b"sgpd" {
        return false;
    }
    if span.end - span.payload < 8 {
        return false;
    }
    let tag: [u8; 4] = container[span.payload + 4..span.payload + 8].try_into().unwrap();
    ENCRYPTION_GROUPING_TYPES.contains(&tag)
}

// ---------------------------------------------------------------------------
// Sample table builders
// ---------------------------------------------------------------------------

fn runs_u64(values: &[u64]) -> Vec<(u64, u64)> {
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for &value in values {
        if let Some(last) = runs.last_mut() {
            if last.1 == value {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, value));
    }
    runs
}

fn make_stts(runs: &[(u64, u64)]) -> Result<Vec<u8>> {
    let mut payload = (runs.len() as u32).to_be_bytes().to_vec();
    for &(count, delta) in runs {
        payload.extend_from_slice(&(count as u32).to_be_bytes());
        payload.extend_from_slice(&(delta as u32).to_be_bytes());
    }
    full_box(b"stts", 0, 0, &payload)
}

fn make_stsz(sizes: &[i64]) -> Result<Vec<u8>> {
    let uniform = if sizes.is_empty() {
        0
    } else if sizes.iter().all(|&s| s == sizes[0]) {
        sizes[0] as u32
    } else {
        0
    };
    let mut payload = uniform.to_be_bytes().to_vec();
    payload.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    if uniform == 0 {
        for &size in sizes {
            payload.extend_from_slice(&(size as u32).to_be_bytes());
        }
    }
    full_box(b"stsz", 0, 0, &payload)
}

fn make_ctts(offsets: &[i64]) -> Result<Vec<u8>> {
    let mut runs: Vec<(u64, i64)> = Vec::new();
    for &value in offsets {
        if let Some(last) = runs.last_mut() {
            if last.1 == value {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, value));
    }
    let version = if offsets.iter().any(|&v| v < 0) { 1 } else { 0 };
    let mut payload = (runs.len() as u32).to_be_bytes().to_vec();
    for &(count, value) in &runs {
        payload.extend_from_slice(&(count as u32).to_be_bytes());
        payload.extend_from_slice(&(value as i32).to_be_bytes());
    }
    full_box(b"ctts", version, 0, &payload)
}

#[derive(Clone, Copy, Debug)]
struct Chunk {
    offset: u64,
    count: u64,
    desc_index: u32,
}

fn make_stsc(chunks: &[Chunk], force_desc_index: Option<u32>) -> Result<Vec<u8>> {
    let mut entries: Vec<(u32, u64, u32)> = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        let desc = force_desc_index.unwrap_or(chunk.desc_index);
        if entries.is_empty() || entries.last().unwrap().1 != chunk.count || entries.last().unwrap().2 != desc {
            entries.push(((index + 1) as u32, chunk.count, desc));
        }
    }
    let mut payload = (entries.len() as u32).to_be_bytes().to_vec();
    for (first, count, desc) in entries {
        payload.extend_from_slice(&first.to_be_bytes());
        payload.extend_from_slice(&(count as u32).to_be_bytes());
        payload.extend_from_slice(&desc.to_be_bytes());
    }
    full_box(b"stsc", 0, 0, &payload)
}

fn make_stss(sample_numbers: &[u32]) -> Result<Vec<u8>> {
    let mut payload = (sample_numbers.len() as u32).to_be_bytes().to_vec();
    for &n in sample_numbers {
        payload.extend_from_slice(&n.to_be_bytes());
    }
    full_box(b"stss", 0, 0, &payload)
}

fn make_chunk_offsets(chunks: &[Chunk], co64: bool) -> Result<Vec<u8>> {
    let mut payload = (chunks.len() as u32).to_be_bytes().to_vec();
    for chunk in chunks {
        if co64 {
            payload.extend_from_slice(&chunk.offset.to_be_bytes());
        } else {
            payload.extend_from_slice(&(chunk.offset as u32).to_be_bytes());
        }
    }
    full_box(if co64 { b"co64" } else { b"stco" }, 0, 0, &payload)
}

// ---------------------------------------------------------------------------
// Track collection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Sample {
    offset: i64,
    size: i64,
    duration: u64,
    cto: i64,
    sync: bool,
    frag_index: usize,
    desc_index: u32,
}

struct Track {
    id: u32,
    trak: Vec<u8>,
    timescale: u64,
    fallback_duration: u64,
    handler: [u8; 4],
    samples: Vec<Sample>,
    rels: Vec<i64>,
    media_duration: u64,
    movie_duration: u64,
    edts_box: Option<Vec<u8>>,
    initial_moov_samples: usize,
    initial_tfdt: Option<u64>,
    sync: bool,
}

fn collect_initial_moov_samples(buf: &[u8], track: &mut Track, mut next_frag_index: usize) -> Result<usize> {
    let Some(mdia_span) = find_child(&track.trak, b"mdia") else {
        return Ok(next_frag_index);
    };
    let mdia = track.trak[mdia_span.start..mdia_span.end].to_vec();
    let Some(minf_span) = find_child(&mdia, b"minf") else {
        return Ok(next_frag_index);
    };
    let minf = mdia[minf_span.start..minf_span.end].to_vec();
    let Some(stbl_span) = find_child(&minf, b"stbl") else {
        return Ok(next_frag_index);
    };
    let stbl = minf[stbl_span.start..stbl_span.end].to_vec();

    let stsz_span = find_child(&stbl, b"stsz");
    let stsc_span = find_child(&stbl, b"stsc");
    let stco_span = find_child(&stbl, b"stco");
    let co64_span = find_child(&stbl, b"co64");
    let (Some(stsz_span), Some(stsc_span)) = (stsz_span, stsc_span) else {
        return Ok(next_frag_index);
    };
    if stco_span.is_none() && co64_span.is_none() {
        return Ok(next_frag_index);
    }

    let stsz_pl = &stbl[stsz_span.payload..stsz_span.end];
    if stsz_pl.len() < 12 {
        return Ok(next_frag_index);
    }
    let uniform_size = get_uint(stsz_pl, 4, 4)? as usize;
    let sample_count = get_uint(stsz_pl, 8, 4)? as usize;
    if sample_count == 0 {
        return Ok(next_frag_index);
    }
    let sizes: Vec<usize> = if uniform_size != 0 {
        vec![uniform_size; sample_count]
    } else {
        if 12 + sample_count * 4 > stsz_pl.len() {
            return Err(Error::new(format!(
                "truncated initial stsz table, count={sample_count}"
            )));
        }
        (0..sample_count)
            .map(|i| read_uint(stsz_pl, 12 + i * 4, 4).unwrap() as usize)
            .collect()
    };

    let mut durations: Vec<u64> = Vec::new();
    if let Some(stts_span) = find_child(&stbl, b"stts") {
        let stts_pl = &stbl[stts_span.payload..stts_span.end];
        if stts_pl.len() >= 8 {
            let run_count = read_uint(stts_pl, 4, 4).unwrap_or(0) as usize;
            let mut pos = 8usize;
            for _ in 0..run_count {
                if pos + 8 > stts_pl.len() {
                    break;
                }
                let rc = read_uint(stts_pl, pos, 4).unwrap_or(0) as usize;
                let rd = read_uint(stts_pl, pos + 4, 4).unwrap_or(0);
                pos += 8;
                durations.extend(std::iter::repeat_n(rd, rc));
            }
        }
    }
    while durations.len() < sample_count {
        durations.push(track.fallback_duration);
    }

    let mut ctos = vec![0i64; sample_count];
    if let Some(ctts_span) = find_child(&stbl, b"ctts") {
        let ctts_pl = &stbl[ctts_span.payload..ctts_span.end];
        if ctts_pl.len() >= 8 {
            let cver = ctts_pl[0];
            let ccount = read_uint(ctts_pl, 4, 4).unwrap_or(0) as usize;
            let mut pos = 8usize;
            let mut idx = 0usize;
            for _ in 0..ccount {
                if pos + 8 > ctts_pl.len() {
                    break;
                }
                let rc = read_uint(ctts_pl, pos, 4).unwrap_or(0) as usize;
                let off_val = if cver == 1 {
                    read_int(ctts_pl, pos + 4, 4).unwrap_or(0)
                } else {
                    read_uint(ctts_pl, pos + 4, 4).unwrap_or(0) as i64
                };
                pos += 8;
                for _ in 0..rc {
                    if idx >= sample_count {
                        break;
                    }
                    ctos[idx] = off_val;
                    idx += 1;
                }
            }
        }
    }

    let mut sync_set: Option<Vec<bool>> = None;
    if let Some(stss_span) = find_child(&stbl, b"stss") {
        let stss_pl = &stbl[stss_span.payload..stss_span.end];
        if stss_pl.len() >= 8 {
            let scount = read_uint(stss_pl, 4, 4).unwrap_or(0) as usize;
            if 8 + scount * 4 <= stss_pl.len() {
                let mut flags = vec![false; sample_count + 1];
                for i in 0..scount {
                    let n = read_uint(stss_pl, 8 + i * 4, 4).unwrap() as usize;
                    if n <= sample_count {
                        flags[n] = true;
                    }
                }
                sync_set = Some(flags);
            }
        }
    }

    let chunk_offsets: Vec<u64> = if let Some(stco_span) = stco_span {
        let co_pl = &stbl[stco_span.payload..stco_span.end];
        let chunk_count = get_uint(co_pl, 4, 4)? as usize;
        if 8 + chunk_count * 4 > co_pl.len() {
            return Err(Error::new(format!("truncated stco table, count={chunk_count}")));
        }
        (0..chunk_count)
            .map(|i| read_uint(co_pl, 8 + i * 4, 4).unwrap())
            .collect()
    } else {
        let co64_span = co64_span.unwrap();
        let co_pl = &stbl[co64_span.payload..co64_span.end];
        let chunk_count = get_uint(co_pl, 4, 4)? as usize;
        if 8 + chunk_count * 8 > co_pl.len() {
            return Err(Error::new(format!("truncated co64 table, count={chunk_count}")));
        }
        (0..chunk_count)
            .map(|i| read_uint(co_pl, 8 + i * 8, 8).unwrap())
            .collect()
    };

    let stsc_pl = &stbl[stsc_span.payload..stsc_span.end];
    let stsc_count = get_uint(stsc_pl, 4, 4)? as usize;
    if stsc_count == 0 {
        return Ok(next_frag_index);
    }
    if 8 + stsc_count * 12 > stsc_pl.len() {
        return Err(Error::new(format!("truncated stsc table, count={stsc_count}")));
    }
    let stsc_entries: Vec<(u32, u32, u32)> = (0..stsc_count)
        .map(|i| {
            let base = 8 + 12 * i;
            (
                read_uint(stsc_pl, base, 4).unwrap() as u32,
                read_uint(stsc_pl, base + 4, 4).unwrap() as u32,
                read_uint(stsc_pl, base + 8, 4).unwrap() as u32,
            )
        })
        .collect();

    let buf_len = buf.len() as i64;
    let mut sample_idx = 0usize;
    let mut ent_idx = 0usize;
    for (chunk_idx, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_num = chunk_idx as u32 + 1;
        while ent_idx + 1 < stsc_entries.len() && chunk_num >= stsc_entries[ent_idx + 1].0 {
            ent_idx += 1;
        }
        let spc = stsc_entries[ent_idx].1;
        let desc_index = if stsc_entries[ent_idx].2 == 0 {
            1
        } else {
            stsc_entries[ent_idx].2
        };
        let mut off = chunk_off as i64;
        let chunk_frag = next_frag_index;
        next_frag_index += 1;
        for _ in 0..spc {
            if sample_idx >= sample_count {
                break;
            }
            let sz = sizes[sample_idx] as i64;
            if sz <= 0 || off < 0 || off + sz > buf_len {
                return Err(Error::new(format!(
                    "initial moov sample out of container bounds, offset={off}, size={sz}"
                )));
            }
            let sync = match &sync_set {
                None => true,
                Some(flags) => *flags.get(sample_idx + 1).unwrap_or(&false),
            };
            if !sync {
                track.sync = false;
            }
            track.samples.push(Sample {
                offset: off,
                size: sz,
                duration: durations[sample_idx],
                cto: ctos[sample_idx],
                sync,
                frag_index: chunk_frag,
                desc_index,
            });
            off += sz;
            sample_idx += 1;
        }
    }
    track.initial_moov_samples = track.samples.len();
    Ok(next_frag_index)
}

struct Tfhd {
    flags: u32,
    track_id: u32,
    base_data_offset: Option<u64>,
    sample_desc_index: Option<u32>,
    default_sample_duration: u64,
    default_sample_size: u64,
    default_sample_flags: u32,
}

fn parse_tfhd(payload: &[u8]) -> Result<Tfhd> {
    let flags = get_uint(payload, 1, 3)? as u32;
    let mut result = Tfhd {
        flags,
        track_id: get_uint(payload, 4, 4)? as u32,
        base_data_offset: None,
        sample_desc_index: None,
        default_sample_duration: 0,
        default_sample_size: 0,
        default_sample_flags: 0,
    };
    let mut pos = 8usize;
    if flags & 0x000001 != 0 {
        result.base_data_offset = Some(get_uint(payload, pos, 8)?);
        pos += 8;
    }
    if flags & 0x000002 != 0 {
        result.sample_desc_index = Some(get_uint(payload, pos, 4)? as u32);
        pos += 4;
    }
    if flags & 0x000008 != 0 {
        result.default_sample_duration = get_uint(payload, pos, 4)?;
        pos += 4;
    }
    if flags & 0x000010 != 0 {
        result.default_sample_size = get_uint(payload, pos, 4)?;
        pos += 4;
    }
    if flags & 0x000020 != 0 {
        result.default_sample_flags = get_uint(payload, pos, 4)? as u32;
    }
    Ok(result)
}

fn parse_tfdt(payload: &[u8]) -> Option<u64> {
    if payload.len() < 8 {
        return None;
    }
    if payload[0] == 1 {
        if payload.len() < 12 {
            return None;
        }
        return read_uint(payload, 4, 8);
    }
    read_uint(payload, 4, 4)
}

fn collect(buf: &[u8]) -> Result<(Vec<u8>, Vec<u8>, Vec<Track>, u64)> {
    let buf_len = buf.len();
    let top = iter_boxes(buf, 0, buf_len)?;
    let mut ftyp: Vec<u8> = Vec::new();
    let mut moov: Vec<u8> = Vec::new();
    for b in &top {
        if b.kind == *b"ftyp" && ftyp.is_empty() {
            ftyp = buf[b.start..b.end()].to_vec();
        } else if b.kind == *b"moov" && moov.is_empty() {
            moov = buf[b.start..b.end()].to_vec();
        }
    }
    if ftyp.is_empty() {
        return Err(Error::new("no ftyp box found in fragmented MP4"));
    }
    if moov.is_empty() {
        return Err(Error::new("no moov box found in fragmented MP4"));
    }
    let (in_mvhd_timescale, _mvhd_duration) = parse_mvhd(&moov)?;
    let trex = parse_trex_defaults(&moov);
    let mut tracks: Vec<Track> = Vec::new();
    let mut frag_counter = 0usize;
    for child in children(&moov) {
        if child.kind != *b"trak" {
            continue;
        }
        let trak = moov[child.start..child.end].to_vec();
        let track_id = trak_track_id(&trak);
        let mut track = Track {
            id: track_id,
            timescale: trak_timescale(&trak),
            fallback_duration: trak_sample_fallback(&trak),
            handler: trak_handler_type(&trak),
            trak,
            samples: Vec::new(),
            rels: Vec::new(),
            media_duration: 0,
            movie_duration: 0,
            edts_box: None,
            initial_moov_samples: 0,
            initial_tfdt: None,
            sync: true,
        };
        frag_counter = collect_initial_moov_samples(buf, &mut track, frag_counter)?;
        tracks.push(track);
    }

    for b in &top {
        if b.kind != *b"moof" {
            continue;
        }
        let start = b.start;
        let end = b.end();
        let frag_index = frag_counter;
        frag_counter += 1;
        let moof = &buf[start..end];
        let moof_size = end - start;
        let mut prev_traf_end: Option<i64> = None;
        for traf_span in children(moof) {
            if traf_span.kind != *b"traf" {
                continue;
            }
            let traf = &moof[traf_span.start..traf_span.end];
            let Some(tfhd_span) = find_child(traf, b"tfhd") else {
                continue;
            };
            let tfhd = parse_tfhd(&traf[tfhd_span.payload..tfhd_span.end])?;
            let Some(track_idx) = tracks.iter().position(|t| t.id == tfhd.track_id) else {
                continue;
            };
            if tracks[track_idx].initial_moov_samples == 0 && tracks[track_idx].initial_tfdt.is_none() {
                if let Some(tfdt_span) = find_child(traf, b"tfdt") {
                    tracks[track_idx].initial_tfdt = parse_tfdt(&traf[tfdt_span.payload..tfdt_span.end]);
                }
            }
            let (trex_desc, trex_dur, trex_size, trex_flags) = trex_lookup(&trex, tfhd.track_id);
            let fallback = tracks[track_idx].fallback_duration;
            let default_duration = if tfhd.default_sample_duration != 0 {
                tfhd.default_sample_duration
            } else if trex_dur != 0 {
                trex_dur
            } else {
                fallback
            };
            let default_size = if tfhd.default_sample_size != 0 {
                tfhd.default_sample_size
            } else {
                trex_size
            };
            let default_flags = if tfhd.default_sample_flags != 0 {
                tfhd.default_sample_flags
            } else {
                trex_flags
            };
            let desc_index = if tfhd.sample_desc_index.unwrap_or(0) != 0 {
                tfhd.sample_desc_index.unwrap()
            } else if trex_desc != 0 {
                trex_desc
            } else {
                1
            };

            let base: i64 = if let Some(bdo) = tfhd.base_data_offset {
                bdo as i64
            } else if tfhd.flags & 0x020000 != 0 {
                start as i64
            } else if let Some(prev) = prev_traf_end {
                prev
            } else {
                start as i64
            };

            let mut cursor: Option<i64> = None;
            for trun_span in children(traf) {
                if trun_span.kind != *b"trun" {
                    continue;
                }
                let tpayload = &traf[trun_span.payload..trun_span.end];
                if tpayload.len() < 8 {
                    return Err(Error::new("truncated trun header"));
                }
                let version = tpayload[0];
                let flags = read_uint(tpayload, 1, 3).unwrap_or(0) as u32;
                let count = read_uint(tpayload, 4, 4).unwrap_or(0) as usize;
                let mut pos = 8usize;
                let mut data_offset: Option<i64> = None;
                if flags & 0x000001 != 0 {
                    data_offset = Some(read_int(tpayload, pos, 4).ok_or_else(|| Error::new("truncated trun data_offset"))?);
                    pos += 4;
                }
                let mut first_flags: Option<u32> = None;
                if flags & 0x000004 != 0 {
                    first_flags = Some(get_uint(tpayload, pos, 4)? as u32);
                    pos += 4;
                }
                if let Some(off) = data_offset {
                    cursor = Some(base + off);
                } else if cursor.is_none() {
                    cursor = Some(if tfhd.base_data_offset.is_some() || prev_traf_end.is_some() {
                        base
                    } else {
                        start as i64 + moof_size as i64
                    });
                }
                let mut offset = cursor.unwrap();
                for sample_index in 0..count {
                    let mut duration = default_duration;
                    let mut size = default_size;
                    let mut sample_flags = if sample_index == 0 {
                        first_flags.unwrap_or(default_flags)
                    } else {
                        default_flags
                    };
                    let mut cto = 0i64;
                    if flags & 0x000100 != 0 {
                        duration = get_uint(tpayload, pos, 4)?;
                        pos += 4;
                    }
                    if flags & 0x000200 != 0 {
                        size = get_uint(tpayload, pos, 4)?;
                        pos += 4;
                    }
                    if flags & 0x000400 != 0 {
                        sample_flags = get_uint(tpayload, pos, 4)? as u32;
                        pos += 4;
                    }
                    if flags & 0x000800 != 0 {
                        cto = if version == 1 {
                            read_int(tpayload, pos, 4).ok_or_else(|| Error::new("truncated trun cto"))?
                        } else {
                            read_uint(tpayload, pos, 4).ok_or_else(|| Error::new("truncated trun cto"))? as i64
                        };
                        pos += 4;
                    }
                    if size == 0 {
                        return Err(Error::new("fragment sample has non-positive size"));
                    }
                    let size_i = size as i64;
                    if offset < 0 || offset + size_i > buf_len as i64 {
                        return Err(Error::new(format!(
                            "fragment sample out of container bounds, offset={offset}, size={size}"
                        )));
                    }
                    let sync = (sample_flags & 0x0001_0000) == 0;
                    tracks[track_idx].samples.push(Sample {
                        offset,
                        size: size_i,
                        duration,
                        cto,
                        sync,
                        frag_index,
                        desc_index,
                    });
                    if !sync {
                        tracks[track_idx].sync = false;
                    }
                    offset += size_i;
                }
                cursor = Some(offset);
            }
            if let Some(c) = cursor {
                prev_traf_end = Some(c);
            }
        }
    }

    let active_indices: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.samples.is_empty())
        .map(|(i, _)| i)
        .collect();
    if active_indices.is_empty() {
        return Err(Error::new("no samples found in fragmented MP4"));
    }
    let mut out_mvhd_timescale = if in_mvhd_timescale != 0 {
        in_mvhd_timescale
    } else {
        tracks[active_indices[0]].timescale
    };
    if active_indices.len() == 1 && tracks[active_indices[0]].timescale != 0 {
        let active_track = &tracks[active_indices[0]];
        if let Some(edts_span) = find_child(&active_track.trak, b"edts") {
            if let Some((_, entries)) = parse_elst(&active_track.trak[edts_span.start..edts_span.end]) {
                if entries.iter().any(|&(sd, mt, _, _)| mt >= 0 && sd == 0) {
                    out_mvhd_timescale = active_track.timescale;
                }
            }
        }
    }

    for track in tracks.iter_mut() {
        track.media_duration = track.samples.iter().map(|s| s.duration).sum();
        let init_tfdt = track.initial_tfdt.unwrap_or(0);
        let (resolved_edts, edit_movie_dur) = resolve_edts(
            &track.trak,
            track.media_duration,
            track.timescale,
            in_mvhd_timescale,
            out_mvhd_timescale,
            init_tfdt,
        )?;
        track.edts_box = resolved_edts;
        track.movie_duration = if let Some(d) = edit_movie_dur {
            d
        } else if track.timescale != 0 && out_mvhd_timescale != 0 {
            mul_div_round(track.media_duration, out_mvhd_timescale, track.timescale)
        } else {
            track.media_duration
        };
    }
    Ok((ftyp, moov, tracks, out_mvhd_timescale))
}

struct Mdat {
    samples: Vec<(usize, usize)>,
    payload_len: u64,
}

fn layout(tracks: &mut [Track], payload_limit: u64) -> Result<(Vec<Mdat>, Vec<Vec<Chunk>>)> {
    let mut mdats: Vec<Mdat> = Vec::new();
    let mut current: Vec<(usize, usize)> = Vec::new();
    let mut current_len: u64 = 0;
    for (track_index, track) in tracks.iter().enumerate() {
        for (sample_index, sample) in track.samples.iter().enumerate() {
            let size = sample.size as u64;
            if size > MAX_SINGLE_SAMPLE {
                return Err(Error::new(format!("sample too large for one mdat, size={size}")));
            }
            if !current.is_empty() && current_len + size > payload_limit {
                mdats.push(Mdat {
                    samples: std::mem::take(&mut current),
                    payload_len: current_len,
                });
                current_len = 0;
            }
            current.push((track_index, sample_index));
            current_len += size;
        }
    }
    if !current.is_empty() {
        mdats.push(Mdat {
            samples: current,
            payload_len: current_len,
        });
    }
    let mut chunks: Vec<Vec<Chunk>> = tracks.iter().map(|_| Vec::new()).collect();
    let mut relative: u64 = 0;
    for mdat in mdats.iter_mut() {
        let payload_start = relative + 8;
        let mut offset = payload_start;
        let samples = &mdat.samples;
        let mut index = 0usize;
        while index < samples.len() {
            let (track_index, first_sample_idx) = samples[index];
            let first_sample = tracks[track_index].samples[first_sample_idx];
            let frag_index = first_sample.frag_index;
            let desc_index = first_sample.desc_index;
            let first_offset = offset;
            let mut count: u64 = 0;
            while index < samples.len() {
                let (ti, si) = samples[index];
                let sample = tracks[ti].samples[si];
                if ti != track_index || sample.frag_index != frag_index || sample.desc_index != desc_index {
                    break;
                }
                tracks[track_index].rels[si] = offset as i64;
                offset += sample.size as u64;
                count += 1;
                index += 1;
            }
            chunks[track_index].push(Chunk {
                offset: first_offset,
                count,
                desc_index,
            });
        }
        mdat.payload_len = offset - payload_start;
        relative = offset;
    }
    Ok((mdats, chunks))
}

fn track_table_boxes(
    track: &Track,
    chunks: &[Chunk],
    co64: bool,
    force_desc_index: Option<u32>,
) -> Result<Vec<Vec<u8>>> {
    let sizes: Vec<i64> = track.samples.iter().map(|s| s.size).collect();
    let durations: Vec<u64> = track.samples.iter().map(|s| s.duration).collect();
    let offsets: Vec<i64> = track.samples.iter().map(|s| s.cto).collect();
    let mut boxes = vec![make_stts(&runs_u64(&durations))?];
    if offsets.iter().any(|&v| v != 0) {
        boxes.push(make_ctts(&offsets)?);
    }
    boxes.push(make_stsc(chunks, force_desc_index)?);
    boxes.push(make_stsz(&sizes)?);
    boxes.push(make_chunk_offsets(chunks, co64)?);
    if !track.sync {
        let sync_numbers: Vec<u32> = track
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.sync)
            .map(|(i, _)| (i + 1) as u32)
            .collect();
        boxes.push(make_stss(&sync_numbers)?);
    }
    Ok(boxes)
}

fn patch_stbl(stbl: &[u8], track: &Track, chunks: &[Chunk], co64: bool) -> Result<Vec<u8>> {
    let mut stsd_box: Vec<u8> = Vec::new();
    let mut preserved_extra: Vec<Vec<u8>> = Vec::new();
    let mut force_desc_index: Option<u32> = None;
    for span in children(stbl) {
        let drop = matches!(&span.kind, b"stts" | b"stsc" | b"stsz" | b"stco" | b"co64" | b"ctts" | b"stss" | b"sdtp");
        if drop || is_encryption_sample_group(stbl, span) {
            continue;
        }
        if span.kind == *b"stsd" {
            let (cleaned, collapsed) = clean_and_collapse_stsd(&stbl[span.start..span.end])?;
            stsd_box = cleaned;
            if collapsed {
                force_desc_index = Some(1);
            }
        } else {
            preserved_extra.push(stbl[span.start..span.end].to_vec());
        }
    }
    let mut body: Vec<u8> = Vec::new();
    if !stsd_box.is_empty() {
        body.extend_from_slice(&stsd_box);
    }
    for box_bytes in track_table_boxes(track, chunks, co64, force_desc_index)? {
        body.extend_from_slice(&box_bytes);
    }
    for extra in &preserved_extra {
        body.extend_from_slice(extra);
    }
    pack_box(b"stbl", &body)
}

fn patch_minf(minf: &[u8], track: &Track, chunks: &[Chunk], co64: bool) -> Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    for span in children(minf) {
        if span.kind == *b"stbl" {
            body.extend_from_slice(&patch_stbl(child_bytes(minf, span), track, chunks, co64)?);
        } else {
            body.extend_from_slice(&minf[span.start..span.end]);
        }
    }
    pack_box(b"minf", &body)
}

fn patch_mdia(mdia: &[u8], track: &Track, chunks: &[Chunk], co64: bool) -> Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    for span in children(mdia) {
        if span.kind == *b"mdhd" {
            body.extend_from_slice(&patch_mdhd(child_bytes(mdia, span), track.media_duration)?);
        } else if span.kind == *b"minf" {
            body.extend_from_slice(&patch_minf(child_bytes(mdia, span), track, chunks, co64)?);
        } else {
            body.extend_from_slice(&mdia[span.start..span.end]);
        }
    }
    pack_box(b"mdia", &body)
}

fn patch_trak(track: &Track, chunks: &[Chunk], co64: bool) -> Result<Vec<u8>> {
    let trak = &track.trak;
    let mut body: Vec<u8> = Vec::new();
    let is_audio = track.handler == *b"soun";
    let mut had_edts = false;
    let mut edts_inserted = false;
    for span in children(trak) {
        if span.kind == *b"tkhd" {
            body.extend_from_slice(&patch_tkhd(child_bytes(trak, span), track.movie_duration, is_audio)?);
            if let Some(edts) = &track.edts_box {
                if find_child(trak, b"edts").is_none() {
                    body.extend_from_slice(edts);
                    edts_inserted = true;
                }
            }
        } else if span.kind == *b"edts" {
            had_edts = true;
            if let Some(edts) = &track.edts_box {
                body.extend_from_slice(edts);
            } else {
                body.extend_from_slice(&trak[span.start..span.end]);
            }
        } else if span.kind == *b"mdia" {
            body.extend_from_slice(&patch_mdia(child_bytes(trak, span), track, chunks, co64)?);
        } else {
            body.extend_from_slice(&trak[span.start..span.end]);
        }
    }
    if let Some(edts) = &track.edts_box {
        if !had_edts && !edts_inserted {
            let mut combined = edts.clone();
            combined.extend_from_slice(&body);
            body = combined;
        }
    }
    pack_box(b"trak", &body)
}

fn build_moov(
    moov: &[u8],
    tracks: &[Track],
    chunks: &[Vec<Chunk>],
    co64: bool,
    mvhd_timescale: u64,
    metadata: Option<&TrackMetadata>,
    meta_padding: usize,
) -> Result<Vec<u8>> {
    let mvhd_duration = tracks
        .iter()
        .filter(|t| !t.samples.is_empty())
        .map(|t| t.movie_duration)
        .max()
        .unwrap_or(0);
    let min_next_track_id = tracks.iter().map(|t| t.id).max().unwrap_or(0) + 1;
    let mut body: Vec<u8> = Vec::new();
    for span in children(moov) {
        let box_type = span.kind;
        if box_type == *b"mvex" || box_type == *b"pssh" {
            continue;
        }
        if box_type == *b"mvhd" {
            body.extend_from_slice(&patch_mvhd(
                child_bytes(moov, span),
                mvhd_timescale,
                mvhd_duration,
                min_next_track_id,
            )?);
            continue;
        }
        if box_type == *b"trak" {
            let raw = &moov[span.start..span.end];
            let track_id = trak_track_id(raw);
            if let Some(track_idx) = tracks.iter().position(|t| t.id == track_id && !t.samples.is_empty()) {
                let track_chunks: &[Chunk] = chunks.get(track_idx).map(|v| v.as_slice()).unwrap_or(&[]);
                body.extend_from_slice(&patch_trak(&tracks[track_idx], track_chunks, co64)?);
            } else {
                body.extend_from_slice(raw);
            }
            continue;
        }
        body.extend_from_slice(&moov[span.start..span.end]);
    }
    let mut built = pack_box(b"moov", &body)?;
    if let Some(md) = metadata {
        if !md.is_empty() {
            built = upsert_moov_metadata(&built, md, meta_padding)?;
        }
    }
    Ok(built)
}

fn make_free_box(total_size: usize) -> Result<Vec<u8>> {
    if total_size < MIN_FREE_BOX_BYTES {
        return Ok(Vec::new());
    }
    pack_box(b"free", &vec![0u8; total_size - 8])
}

fn assemble(
    ftyp: &[u8],
    moov: &[u8],
    tracks: &[Track],
    mvhd_timescale: u64,
    chunks: &[Vec<Chunk>],
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    free_box_len: usize,
    meta_padding: usize,
) -> Result<Vec<u8>> {
    let empty_chunks: Vec<Vec<Chunk>> = chunks
        .iter()
        .map(|track_chunks| {
            track_chunks
                .iter()
                .map(|c| Chunk {
                    offset: 0,
                    count: c.count,
                    desc_index: c.desc_index,
                })
                .collect()
        })
        .collect();
    let mut probe = build_moov(
        moov,
        tracks,
        &empty_chunks,
        false,
        mvhd_timescale,
        metadata,
        meta_padding,
    )?;
    let base_of = |probe_len: usize| -> u64 {
        if faststart {
            (ftyp.len() + probe_len + free_box_len) as u64
        } else {
            ftyp.len() as u64
        }
    };
    let mut base = base_of(probe.len());
    let mut need_co64 = false;
    for track_chunks in chunks {
        if track_chunks.iter().any(|c| base + c.offset > U32_MAX) {
            need_co64 = true;
            break;
        }
    }
    if need_co64 {
        probe = build_moov(
            moov,
            tracks,
            &empty_chunks,
            true,
            mvhd_timescale,
            metadata,
            meta_padding,
        )?;
        base = base_of(probe.len());
    }
    let resolved: Vec<Vec<Chunk>> = chunks
        .iter()
        .map(|track_chunks| {
            track_chunks
                .iter()
                .map(|c| Chunk {
                    offset: base + c.offset,
                    count: c.count,
                    desc_index: c.desc_index,
                })
                .collect()
        })
        .collect();
    build_moov(
        moov,
        tracks,
        &resolved,
        need_co64,
        mvhd_timescale,
        metadata,
        meta_padding,
    )
}

fn emit_mdats(buf: &[u8], out: &mut Vec<u8>, mdats: &[Mdat], tracks: &[Track]) -> Result<()> {
    for mdat in mdats {
        let payload_len = mdat.payload_len;
        let total = 8 + payload_len;
        if total <= U32_MAX {
            out.extend_from_slice(&(total as u32).to_be_bytes());
            out.extend_from_slice(b"mdat");
        } else {
            out.extend_from_slice(&1u32.to_be_bytes());
            out.extend_from_slice(b"mdat");
            out.extend_from_slice(&(16 + payload_len).to_be_bytes());
        }
        for &(track_index, sample_index) in &mdat.samples {
            let sample = tracks[track_index].samples[sample_index];
            let start = sample.offset as usize;
            let size = sample.size as usize;
            let chunk = &buf[start..start + size];
            out.extend_from_slice(chunk);
        }
    }
    Ok(())
}

fn defragment_into(
    buf: &[u8],
    write: &mut dyn FnMut(&[u8]),
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    free_padding: usize,
) -> Result<usize> {
    let (orig_ftyp, moov, mut tracks, mvhd_timescale) = collect(buf)?;
    let ftyp = build_progressive_ftyp(&orig_ftyp, &tracks)?;
    for track in tracks.iter_mut() {
        track.rels = vec![0; track.samples.len()];
    }
    let (mdats, chunks) = layout(&mut tracks, MAX_MDAT_PAYLOAD)?;
    let padded = faststart && free_padding >= MIN_FREE_BOX_BYTES;
    let pad_in_meta = padded && metadata.map(|m| !m.is_empty()).unwrap_or(false);
    let free_box = if padded && !pad_in_meta {
        make_free_box(free_padding)?
    } else {
        Vec::new()
    };
    let final_moov = assemble(
        &ftyp,
        &moov,
        &tracks,
        mvhd_timescale,
        &chunks,
        metadata,
        faststart,
        free_box.len(),
        if pad_in_meta { free_padding } else { 0 },
    )?;
    write(&ftyp);
    let mut mdat_bytes = Vec::new();
    emit_mdats(buf, &mut mdat_bytes, &mdats, &tracks)?;
    if faststart {
        write(&final_moov);
        if !free_box.is_empty() {
            write(&free_box);
        }
        write(&mdat_bytes);
    } else {
        write(&mdat_bytes);
        write(&final_moov);
    }
    Ok(tracks.iter().map(|t| t.samples.len()).sum())
}

/// Convert fragmented MP4 bytes to progressive M4A/MP4 bytes (in memory).
pub fn defragment_bytes(
    data: &[u8],
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    free_padding: usize,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut sink = |chunk: &[u8]| out.extend_from_slice(chunk);
        defragment_into(data, &mut sink, metadata, faststart, free_padding)?;
    }
    Ok(out)
}

/// Convert a fragmented MP4 file to a progressive M4A/MP4 file; returns sample count.
pub fn defragment_file(
    src: &Path,
    dst: &Path,
    overwrite: bool,
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    free_padding: usize,
    fsync: bool,
) -> Result<usize> {
    if dst.exists() && !overwrite {
        return Err(Error::new(format!(
            "refusing to overwrite existing output, path={}",
            dst.display()
        )));
    }
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| Error::new(format!("create dir: {e}")))?;
        }
    }
    let data = std::fs::read(src).map_err(|e| Error::new(format!("read source: {e}")))?;
    let mut out = Vec::new();
    let mut sink = |chunk: &[u8]| out.extend_from_slice(chunk);
    let count = {
        let res = defragment_into(&data, &mut sink, metadata, faststart, free_padding);
        res?
    };
    let tmp = dst.with_file_name(format!(
        "{}.part",
        dst.file_name().and_then(|n| n.to_str()).unwrap_or("out")
    ));
    use std::io::Write;

    let mut file = std::fs::File::create(&tmp).map_err(|e| Error::new(format!("write output: {e}")))?;
    file.write_all(&out)
        .map_err(|e| Error::new(format!("write output: {e}")))?;
    file.flush()
        .map_err(|e| Error::new(format!("write output: {e}")))?;
    if fsync {
        file.sync_all()
            .map_err(|e| Error::new(format!("sync output: {e}")))?;
    }
    drop(file);
    std::fs::rename(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        Error::new(format!("rename output: {e}"))
    })?;
    Ok(count)
}
