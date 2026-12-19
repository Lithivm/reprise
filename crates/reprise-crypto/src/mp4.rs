//! MP4/M4A tagging, faststart remuxing, and Classic (non-fragmented) track decryption.
//!
//! Rust port of the offline parts of hiro/media.py and media_pipeline.finalize
//! (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;

use crate::aescrypto::aes128_cbc_decrypt_nopad;
use crate::error::{Error, Result};
use crate::media::iter_boxes;

const IMAGE_TYPE_JPEG: u32 = 13;
const IMAGE_TYPE_PNG: u32 = 14;
const DATA_TYPE_UTF8: u32 = 1;
const DATA_TYPE_INT: u32 = 21;
pub const FREE_FORM_MEAN: &str = "com.apple.iTunes";
/// iTunes freeform tag key used to flag files with repaired ALAC escape frames.
pub const MP4_ALAC_BROKEN_KEY: &str = "AlacBroken";
const MP4_INT32_MAX: i64 = 0x7FFF_FFFF;
const MP4_INT64_MAX: i64 = 0x7FFF_FFFF_FFFF_FFFF;
const FASTSTART_HEAD_TYPES: [[u8; 4]; 2] = [*b"ftyp", *b"pdin"];
const MOOV_OFFSET_CONTAINERS: [[u8; 4]; 5] =
    [*b"moov", *b"trak", *b"mdia", *b"minf", *b"stbl"];
const BLOCK: usize = 16;
const CLASSIC_VIDEO_OFFSET: usize = 16;
const CLASSIC_VIDEO_STRIDE: usize = 512;
const CLASSIC_VIDEO_CHUNK: usize = 32;

/// Structured MP4/M4A tags and embedded cover artwork for one track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track_number: Option<i32>,
    pub track_total: Option<i32>,
    pub disc_number: Option<i32>,
    pub disc_total: Option<i32>,
    pub year: String,
    pub release_date: String,
    pub genre: String,
    pub composer: String,
    pub lyrics: String,
    pub artwork: Option<Vec<u8>>,
    pub artwork_mime: String,
    pub sort_title: String,
    pub sort_artist: String,
    pub sort_album: String,
    pub sort_album_artist: String,
    pub sort_composer: String,
    pub copyright: String,
    pub publisher: String,
    pub purchase_date: String,
    pub track_title: String,
    pub comment: String,
    pub performer: String,
    pub release_time: String,
    pub upc: String,
    pub isrc: String,
    pub artists: Vec<String>,
    pub album_artists: Vec<String>,
    pub compilation: bool,
    pub rating: i32,
    pub catalog_id: i64,
    pub playlist_id: i64,
    pub artist_id: i64,
    pub composer_id: i64,
    pub genre_id: i64,
    pub storefront_id: i64,
    pub alac_broken: String,
}

impl TrackMetadata {
    pub fn is_empty(&self) -> bool {
        self.title.is_empty()
            && self.artist.is_empty()
            && self.album.is_empty()
            && self.album_artist.is_empty()
            && self.track_number.unwrap_or(0) == 0
            && self.disc_number.unwrap_or(0) == 0
            && self.year.is_empty()
            && self.release_date.is_empty()
            && self.genre.is_empty()
            && self.composer.is_empty()
            && self.lyrics.is_empty()
            && self.artwork.as_ref().map(|a| a.is_empty()).unwrap_or(true)
            && self.sort_title.is_empty()
            && self.sort_artist.is_empty()
            && self.sort_album.is_empty()
            && self.sort_album_artist.is_empty()
            && self.sort_composer.is_empty()
            && self.copyright.is_empty()
            && self.publisher.is_empty()
            && self.purchase_date.is_empty()
            && self.track_title.is_empty()
            && self.comment.is_empty()
            && self.performer.is_empty()
            && self.release_time.is_empty()
            && self.upc.is_empty()
            && self.isrc.is_empty()
            && self.artists.is_empty()
            && self.album_artists.is_empty()
            && !self.compilation
            && self.rating == 0
            && self.catalog_id == 0
            && self.playlist_id == 0
            && self.artist_id == 0
            && self.composer_id == 0
            && self.genre_id == 0
            && self.storefront_id == 0
            && self.alac_broken.is_empty()
    }
}

pub(crate) fn pack_box(kind: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    if kind.len() != 4 {
        return Err(Error::new("box type must be 4 bytes"));
    }
    let total = 8u64 + payload.len() as u64;
    let mut out = Vec::with_capacity(total as usize);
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

/// Return MP4 `covr` data-type indicator (13=JPEG, 14=PNG) or None.
pub fn detect_image_type(data: &[u8], mime: &str) -> Option<u32> {
    if data.is_empty() {
        return None;
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(IMAGE_TYPE_JPEG);
    }
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(IMAGE_TYPE_PNG);
    }
    let lower = mime.to_lowercase();
    if lower.contains("png") {
        return Some(IMAGE_TYPE_PNG);
    }
    if lower.contains("jpeg") || lower.contains("jpg") {
        return Some(IMAGE_TYPE_JPEG);
    }
    None
}

fn build_data_atom(data_type: u32, value: &[u8]) -> Result<Vec<u8>> {
    let mut payload = data_type.to_be_bytes().to_vec();
    payload.extend_from_slice(&[0u8; 4]);
    payload.extend_from_slice(value);
    pack_box(b"data", &payload)
}

fn build_freeform_multi_atom(name: &str, values: &[String]) -> Result<Vec<u8>> {
    let mut mean_payload = vec![0u8; 4];
    mean_payload.extend_from_slice(FREE_FORM_MEAN.as_bytes());
    let mean = pack_box(b"mean", &mean_payload)?;
    let mut label_payload = vec![0u8; 4];
    label_payload.extend_from_slice(name.as_bytes());
    let label = pack_box(b"name", &label_payload)?;
    let mut payload = Vec::new();
    payload.extend_from_slice(&mean);
    payload.extend_from_slice(&label);
    for value in values {
        payload.extend_from_slice(&build_data_atom(DATA_TYPE_UTF8, value.as_bytes())?);
    }
    pack_box(b"----", &payload)
}

fn build_freeform_atom(name: &str, value: &str) -> Result<Vec<u8>> {
    build_freeform_multi_atom(name, &[value.to_owned()])
}

fn build_freeform_atom_mean(name: &str, value: &str, mean: &str) -> Result<Vec<u8>> {
    let mut mean_payload = vec![0u8; 4];
    mean_payload.extend_from_slice(mean.as_bytes());
    let mean_box = pack_box(b"mean", &mean_payload)?;
    let mut label_payload = vec![0u8; 4];
    label_payload.extend_from_slice(name.as_bytes());
    let label = pack_box(b"name", &label_payload)?;
    let mut payload = Vec::new();
    payload.extend_from_slice(&mean_box);
    payload.extend_from_slice(&label);
    payload.extend_from_slice(&build_data_atom(DATA_TYPE_UTF8, value.as_bytes())?);
    pack_box(b"----", &payload)
}

fn to_width_bytes(value: u64, width: usize) -> Vec<u8> {
    let raw = value.to_be_bytes();
    let mut out = vec![0u8; width];
    if width >= 8 {
        out[width - 8..].copy_from_slice(&raw);
    } else {
        out.copy_from_slice(&raw[8 - width..]);
    }
    out
}

/// Build a big-endian signed integer `data` atom, widening past i32::MAX.
pub fn build_integer_atom(value: i64, minimum_bytes: usize) -> Result<Vec<u8>> {
    if value < 0 {
        return Err(Error::new(format!(
            "MP4 integer atom must be non-negative, got {value}"
        )));
    }
    if value > MP4_INT64_MAX {
        return Err(Error::new(format!(
            "MP4 integer atom exceeds 8-byte signed limit, got {value}"
        )));
    }
    let mut width = minimum_bytes.max(4);
    if value > MP4_INT32_MAX {
        width = width.max(8);
    }
    let bytes = to_width_bytes(value as u64, width);
    build_data_atom(DATA_TYPE_INT, &bytes)
}

fn build_byte_atom(value: i32) -> Result<Vec<u8>> {
    if !(0..=0xFF).contains(&value) {
        return Err(Error::new(format!(
            "MP4 byte atom exceeds limit, got {value}"
        )));
    }
    build_data_atom(DATA_TYPE_INT, &[value as u8])
}

fn trim_text(value: &str, is_lyrics: bool) -> &str {
    if is_lyrics {
        value.trim_matches(|c| c == '\r' || c == '\n')
    } else {
        value.trim()
    }
}

/// Build an iTunes-compatible MP4 `ilst` box from track metadata.
pub fn build_ilst_box(metadata: &TrackMetadata) -> Result<Vec<u8>> {
    let mut items: Vec<u8> = Vec::new();
    let date_source = if !metadata.release_date.is_empty() {
        &metadata.release_date
    } else {
        &metadata.year
    };
    let date_value = date_source.trim();
    let text_fields: [(&[u8; 4], &str); 18] = [
        (b"\xa9nam", &metadata.title),
        (b"\xa9ART", &metadata.artist),
        (b"\xa9alb", &metadata.album),
        (b"aART", &metadata.album_artist),
        (b"\xa9day", date_value),
        (b"\xa9gen", &metadata.genre),
        (b"\xa9wrt", &metadata.composer),
        (b"\xa9lyr", &metadata.lyrics),
        (b"sonm", &metadata.sort_title),
        (b"soar", &metadata.sort_artist),
        (b"soal", &metadata.sort_album),
        (b"soaa", &metadata.sort_album_artist),
        (b"soco", &metadata.sort_composer),
        (b"cprt", &metadata.copyright),
        (b"\xa9pub", &metadata.publisher),
        (b"purd", &metadata.purchase_date),
        (b"\xa9trk", &metadata.track_title),
        (b"\xa9cmt", &metadata.comment),
    ];
    for (atom, raw_value) in text_fields {
        let text = trim_text(raw_value, atom == b"\xa9lyr");
        if !text.is_empty() {
            let data = build_data_atom(DATA_TYPE_UTF8, text.as_bytes())?;
            items.extend_from_slice(&pack_box(atom, &data)?);
        }
    }

    if let Some(number) = metadata.track_number.filter(|n| *n > 0) {
        let track_num = number.clamp(0, 65535) as u16;
        let track_tot = metadata.track_total.unwrap_or(0).clamp(0, 65535) as u16;
        let mut value = Vec::new();
        value.extend_from_slice(&0u16.to_be_bytes());
        value.extend_from_slice(&track_num.to_be_bytes());
        value.extend_from_slice(&track_tot.to_be_bytes());
        value.extend_from_slice(&0u16.to_be_bytes());
        let data = build_data_atom(0, &value)?;
        items.extend_from_slice(&pack_box(b"trkn", &data)?);
    }

    if let Some(number) = metadata.disc_number.filter(|n| *n > 0) {
        let disc_num = number.clamp(0, 65535) as u16;
        let disc_tot = metadata.disc_total.unwrap_or(0).clamp(0, 65535) as u16;
        let mut value = Vec::new();
        value.extend_from_slice(&0u16.to_be_bytes());
        value.extend_from_slice(&disc_num.to_be_bytes());
        value.extend_from_slice(&disc_tot.to_be_bytes());
        let data = build_data_atom(0, &value)?;
        items.extend_from_slice(&pack_box(b"disk", &data)?);
    }

    if let Some(artwork) = metadata.artwork.as_ref().filter(|a| !a.is_empty()) {
        if let Some(image_type) = detect_image_type(artwork, &metadata.artwork_mime) {
            let data = build_data_atom(image_type, artwork)?;
            items.extend_from_slice(&pack_box(b"covr", &data)?);
        }
    }

    let integer_fields: [(&[u8; 4], i64, usize); 6] = [
        (b"cnID", metadata.catalog_id, 4),
        (b"plID", metadata.playlist_id, 8),
        (b"atID", metadata.artist_id, 4),
        (b"cmID", metadata.composer_id, 4),
        (b"geID", metadata.genre_id, 4),
        (b"sfID", metadata.storefront_id, 4),
    ];
    for (atom, number, minimum) in integer_fields {
        if number != 0 {
            let atom_bytes = build_integer_atom(number, minimum)?;
            items.extend_from_slice(&pack_box(atom, &atom_bytes)?);
        }
    }

    if metadata.rating != 0 {
        items.extend_from_slice(&pack_box(b"rtng", &build_byte_atom(metadata.rating)?)?);
    }

    if metadata.compilation {
        items.extend_from_slice(&pack_box(b"cpil", &build_byte_atom(1)?)?);
    }

    let freeforms: [(&str, &str); 6] = [
        ("PERFORMER", &metadata.performer),
        ("RELEASETIME", &metadata.release_time),
        ("ISRC", &metadata.isrc),
        ("LABEL", &metadata.publisher),
        ("UPC", &metadata.upc),
        (MP4_ALAC_BROKEN_KEY, &metadata.alac_broken),
    ];
    for (name, value) in freeforms {
        let text = value.trim();
        if !text.is_empty() {
            items.extend_from_slice(&build_freeform_atom(name, text)?);
        }
    }

    let multi_fields: [(&str, &[String]); 2] = [
        ("ARTISTS", &metadata.artists),
        ("ALBUMARTISTS", &metadata.album_artists),
    ];
    for (name, values) in multi_fields {
        let clean: Vec<String> = values
            .iter()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .collect();
        if clean.len() > 1 {
            items.extend_from_slice(&build_freeform_multi_atom(name, &clean)?);
        }
    }

    pack_box(b"ilst", &items)
}

/// Build a QuickTime/MP4 `meta` FullBox containing `hdlr(mdir/appl)` + `ilst`.
pub fn build_meta_box(metadata: &TrackMetadata, padding: usize) -> Result<Vec<u8>> {
    let mut hdlr_payload = vec![0u8; 8];
    hdlr_payload.extend_from_slice(b"mdir");
    hdlr_payload.extend_from_slice(b"appl");
    hdlr_payload.extend_from_slice(&[0u8; 8]);
    hdlr_payload.push(0);
    let hdlr = pack_box(b"hdlr", &hdlr_payload)?;
    let ilst = build_ilst_box(metadata)?;
    let free = if padding >= 8 {
        pack_box(b"free", &vec![0u8; padding - 8])?
    } else {
        Vec::new()
    };
    let mut payload = vec![0u8; 4];
    payload.extend_from_slice(&hdlr);
    payload.extend_from_slice(&ilst);
    payload.extend_from_slice(&free);
    pack_box(b"meta", &payload)
}

/// Insert or replace `udta/meta/ilst` inside a `moov` box.
pub fn upsert_moov_metadata(
    moov_bytes: &[u8],
    metadata: &TrackMetadata,
    padding: usize,
) -> Result<Vec<u8>> {
    if metadata.is_empty() {
        return Ok(moov_bytes.to_vec());
    }
    let top = iter_boxes(moov_bytes, 0, moov_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"moov" {
        return Err(Error::new("expected a single moov box"));
    }
    let payload_start = top[0].payload_start();
    let end = top[0].end();
    let meta_box = build_meta_box(metadata, padding)?;
    let mut children: Vec<u8> = Vec::new();
    let mut found_udta = false;
    for child in iter_boxes(moov_bytes, payload_start, end)? {
        if child.kind == *b"udta" && !found_udta {
            found_udta = true;
            let mut udta_children: Vec<u8> = Vec::new();
            if let Ok(grandchildren) = iter_boxes(moov_bytes, child.payload_start(), child.end())
            {
                for g in grandchildren {
                    if g.kind != *b"meta" {
                        udta_children.extend_from_slice(&moov_bytes[g.start..g.end()]);
                    }
                }
            }
            udta_children.extend_from_slice(&meta_box);
            children.extend_from_slice(&pack_box(b"udta", &udta_children)?);
        } else {
            children.extend_from_slice(&moov_bytes[child.start..child.end()]);
        }
    }
    if !found_udta {
        children.extend_from_slice(&pack_box(b"udta", &meta_box)?);
    }
    pack_box(b"moov", &children)
}

/// One top-level box location: type, absolute start offset, and total size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopLevelBox {
    pub kind: [u8; 4],
    pub start: usize,
    pub size: usize,
}

/// Return `[(kind, start, size), ...]` for every top-level box in `data`.
pub fn list_top_level_boxes_bytes(data: &[u8]) -> Result<Vec<TopLevelBox>> {
    let mut boxes = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= data.len() {
        let mut size = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[offset + 4..offset + 8].try_into().unwrap();
        let header: usize = 8;
        let header = if size == 1 {
            if offset + 16 > data.len() {
                return Err(Error::new(format!(
                    "truncated extended box header {}: offset={offset}",
                    String::from_utf8_lossy(&kind)
                )));
            }
            size = u64::from_be_bytes(data[offset + 8..offset + 16].try_into().unwrap());
            16
        } else if size == 0 {
            size = (data.len() - offset) as u64;
            header
        } else {
            header
        };
        if size < header as u64 || size > (data.len() - offset) as u64 {
            return Err(Error::new(format!(
                "malformed box {}: offset={offset} size={size}",
                String::from_utf8_lossy(&kind)
            )));
        }
        boxes.push(TopLevelBox {
            kind,
            start: offset,
            size: size as usize,
        });
        offset += size as usize;
    }
    Ok(boxes)
}

/// Return `[(kind, start, size), ...]` for every top-level box in a file.
pub fn list_top_level_boxes_file(path: &std::path::Path) -> Result<Vec<TopLevelBox>> {
    let data = std::fs::read(path)
        .map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
    list_top_level_boxes_bytes(&data)
}

/// Parse one `----` freeform atom's own `mean`/`name`/UTF-8 `data` values.
fn parse_freeform_atom(
    data: &[u8],
    payload: usize,
    end: usize,
) -> Result<(String, String, Vec<String>)> {
    let mut mean = String::new();
    let mut name = String::new();
    let mut values: Vec<String> = Vec::new();
    for child in iter_boxes(data, payload, end)? {
        let body = &data[child.payload_start()..child.end()];
        if child.kind == *b"mean" && body.len() >= 4 {
            mean = String::from_utf8_lossy(&body[4..]).into_owned();
        } else if child.kind == *b"name" && body.len() >= 4 {
            name = String::from_utf8_lossy(&body[4..]).into_owned();
        } else if child.kind == *b"data" && body.len() >= 8 {
            let data_type = u32::from_be_bytes(body[0..4].try_into().unwrap());
            if data_type == 0 || data_type == DATA_TYPE_UTF8 {
                if let Ok(text) = std::str::from_utf8(&body[8..]) {
                    values.push(text.to_owned());
                }
            }
        }
    }
    Ok((mean, name, values))
}

/// `(version_flags, child_start)` for a meta box payload region.
fn meta_children_span(data: &[u8], payload: usize, end: usize) -> Result<([u8; 4], usize)> {
    if end.saturating_sub(payload) >= 4
        && crate::media::boxes_fill_exactly(data, payload + 4, end)
    {
        let mut version_flags = [0u8; 4];
        version_flags.copy_from_slice(&data[payload..payload + 4]);
        return Ok((version_flags, payload + 4));
    }
    if crate::media::boxes_fill_exactly(data, payload, end) {
        return Ok(([0, 0, 0, 0], payload));
    }
    Err(Error::new("malformed meta box in moov/udta"))
}

fn build_meta_hdlr_box() -> Result<Vec<u8>> {
    let mut payload = vec![0u8; 8];
    payload.extend_from_slice(b"mdir");
    payload.extend_from_slice(b"appl");
    payload.extend_from_slice(&[0u8; 8]);
    payload.push(0);
    pack_box(b"hdlr", &payload)
}

/// Insert or replace the freeform tag inside a standalone `ilst` box.
fn upsert_ilst_freeform_box(
    ilst_bytes: &[u8],
    name: &str,
    value: &str,
    mean: &str,
) -> Result<Vec<u8>> {
    let top = iter_boxes(ilst_bytes, 0, ilst_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"ilst" {
        return Err(Error::new("expected a single ilst box"));
    }
    let payload = top[0].payload_start();
    let end = top[0].end();
    let new_atom = build_freeform_atom_mean(name, value, mean)?;
    let target_lower = name.to_lowercase();
    let mut items: Vec<u8> = Vec::new();
    let mut replaced = false;
    for child in iter_boxes(ilst_bytes, payload, end)? {
        if child.kind == *b"----" {
            match parse_freeform_atom(ilst_bytes, child.payload_start(), child.end()) {
                Ok((parsed_mean, parsed_name, _)) => {
                    if parsed_mean == mean && parsed_name.to_lowercase() == target_lower {
                        if !replaced {
                            items.extend_from_slice(&new_atom);
                            replaced = true;
                        }
                        continue;
                    }
                }
                Err(_) => {
                    items.extend_from_slice(&ilst_bytes[child.start..child.end()]);
                    continue;
                }
            }
        }
        items.extend_from_slice(&ilst_bytes[child.start..child.end()]);
    }
    if !replaced {
        items.extend_from_slice(&new_atom);
    }
    pack_box(b"ilst", &items)
}

/// Insert or replace the freeform tag inside a standalone `meta` box, absorbing
/// size deltas into existing `free`/`skip` padding so `moov` keeps its length.
fn upsert_meta_freeform_box(
    meta_bytes: &[u8],
    name: &str,
    value: &str,
    mean: &str,
) -> Result<Vec<u8>> {
    let top = iter_boxes(meta_bytes, 0, meta_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"meta" {
        return Err(Error::new("expected a single meta box"));
    }
    let payload = top[0].payload_start();
    let end = top[0].end();
    let (version_flags, child_start) = meta_children_span(meta_bytes, payload, end)?;
    let raw_children: Vec<([u8; 4], Vec<u8>)> = iter_boxes(meta_bytes, child_start, end)?
        .into_iter()
        .map(|child| (child.kind, meta_bytes[child.start..child.end()].to_vec()))
        .collect();

    let mut children = raw_children.clone();
    let ilst_idx = children.iter().position(|(kind, _)| *kind == *b"ilst");
    let mut ilst_idx = ilst_idx;
    if let Some(idx) = ilst_idx {
        let updated = upsert_ilst_freeform_box(&children[idx].1, name, value, mean)?;
        children[idx].1 = updated;
    } else {
        let new_ilst = pack_box(b"ilst", &build_freeform_atom_mean(name, value, mean)?)?;
        if !children.iter().any(|(kind, _)| *kind == *b"hdlr") {
            children.insert(0, (*b"hdlr", build_meta_hdlr_box()?));
        }
        let mut insert_at = children.len();
        while insert_at > 0
            && (children[insert_at - 1].0 == *b"free" || children[insert_at - 1].0 == *b"skip")
        {
            insert_at -= 1;
        }
        children.insert(insert_at, (*b"ilst", new_ilst));
        ilst_idx = Some(insert_at);
    }

    // Absorb any size delta into free/skip padding (preferring the slot right
    // after ilst where iTunes/TagLib/Mutagen expect tag padding).
    let mut pad_start = ilst_idx.unwrap_or(0) + 1;
    let mut pad_end = pad_start;
    while pad_end < children.len()
        && (children[pad_end].0 == *b"free" || children[pad_end].0 == *b"skip")
    {
        pad_end += 1;
    }
    if pad_end == pad_start {
        let mut tail_start = children.len();
        while tail_start > 0
            && (children[tail_start - 1].0 == *b"free" || children[tail_start - 1].0 == *b"skip")
        {
            tail_start -= 1;
        }
        if tail_start < children.len() {
            pad_start = tail_start;
            pad_end = children.len();
        }
    }

    if pad_end > pad_start {
        let mut before: Vec<u8> = Vec::new();
        for (_, raw) in &children[..pad_start] {
            before.extend_from_slice(raw);
        }
        let mut after: Vec<u8> = Vec::new();
        for (_, raw) in &children[pad_end..] {
            after.extend_from_slice(raw);
        }
        let mut base_payload = version_flags.to_vec();
        base_payload.extend_from_slice(&before);
        base_payload.extend_from_slice(&after);
        let base_meta = pack_box(b"meta", &base_payload)?;
        let slack = meta_bytes.len() as i64 - base_meta.len() as i64;
        if slack == 0 {
            return Ok(base_meta);
        }
        if slack >= 8 {
            let mut payload = version_flags.to_vec();
            payload.extend_from_slice(&before);
            payload.extend_from_slice(&pack_box(b"free", &vec![0u8; (slack - 8) as usize])?);
            payload.extend_from_slice(&after);
            return pack_box(b"meta", &payload);
        }
        return Ok(base_meta);
    }

    let mut payload = version_flags.to_vec();
    for (_, raw) in &children {
        payload.extend_from_slice(raw);
    }
    pack_box(b"meta", &payload)
}

/// Split a `udta` payload into child boxes plus an optional 4-byte terminator.
fn split_udta_children(
    data: &[u8],
    payload: usize,
    end: usize,
) -> Result<(Vec<crate::media::BmffBox>, Option<[u8; 4]>)> {
    let mut parse_end = end;
    let mut terminator = None;
    if end.saturating_sub(payload) >= 4
        && data[end - 4..end] == [0, 0, 0, 0]
        && !crate::media::boxes_fill_exactly(data, payload, end)
        && crate::media::boxes_fill_exactly(data, payload, end - 4)
    {
        parse_end = end - 4;
        terminator = Some([0, 0, 0, 0]);
    }
    let boxes = iter_boxes(data, payload, parse_end)?;
    if parse_end > payload && (boxes.is_empty() || boxes.last().unwrap().end() != parse_end) {
        return Err(Error::new("malformed udta box in moov"));
    }
    Ok((boxes, terminator))
}

/// Insert or update one freeform tag in the `moov/udta/meta/ilst` tree.
///
/// Prefers updating a `udta` that already carries a `meta` box (multi-`udta`
/// files never split tags across boxes) and preserves unrelated atoms.
pub fn upsert_moov_freeform_tag(
    moov_bytes: &[u8],
    name: &str,
    value: &str,
    mean: &str,
) -> Result<Vec<u8>> {
    let clean_name = name.trim();
    let clean_value = value.trim();
    if clean_name.is_empty() || clean_value.is_empty() {
        return Ok(moov_bytes.to_vec());
    }
    let top = iter_boxes(moov_bytes, 0, moov_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"moov" {
        return Err(Error::new("expected a single moov box"));
    }
    let payload = top[0].payload_start();
    let end = top[0].end();
    let fresh_meta = {
        let ilst = pack_box(b"ilst", &build_freeform_atom_mean(clean_name, clean_value, mean)?)?;
        let mut meta_payload = vec![0u8; 4];
        meta_payload.extend_from_slice(&build_meta_hdlr_box()?);
        meta_payload.extend_from_slice(&ilst);
        pack_box(b"meta", &meta_payload)?
    };
    let moov_children = iter_boxes(moov_bytes, payload, end)?;

    // Inspect all udta boxes first: prefer udta box(es) that already carry a
    // meta box so multi-udta files never split tags across two udta boxes.
    let mut parsed: Vec<Option<(Vec<crate::media::BmffBox>, Option<[u8; 4]>, bool)>> =
        (0..moov_children.len()).map(|_| None).collect();
    let mut udta_with_meta: Vec<usize> = Vec::new();
    let mut first_udta_idx: Option<usize> = None;
    for (idx, child) in moov_children.iter().enumerate() {
        if child.kind != *b"udta" {
            continue;
        }
        if first_udta_idx.is_none() {
            first_udta_idx = Some(idx);
        }
        let (u_boxes, u_term) =
            split_udta_children(moov_bytes, child.payload_start(), child.end())?;
        let has_meta = u_boxes.iter().any(|u| u.kind == *b"meta");
        parsed[idx] = Some((u_boxes, u_term, has_meta));
        if has_meta {
            udta_with_meta.push(idx);
        }
    }
    let target_udtas: Vec<usize> = if !udta_with_meta.is_empty() {
        udta_with_meta
    } else if let Some(idx) = first_udta_idx {
        vec![idx]
    } else {
        Vec::new()
    };

    let mut children: Vec<u8> = Vec::new();
    for (idx, child) in moov_children.iter().enumerate() {
        if target_udtas.contains(&idx) {
            let (u_boxes, u_term, _) = parsed[idx].take().unwrap();
            let mut udta_children: Vec<u8> = Vec::new();
            let mut found_meta = false;
            for u in &u_boxes {
                if u.kind == *b"meta" && !found_meta {
                    found_meta = true;
                    udta_children.extend_from_slice(&upsert_meta_freeform_box(
                        &moov_bytes[u.start..u.end()],
                        clean_name,
                        clean_value,
                        mean,
)?);
                } else {
                    udta_children.extend_from_slice(&moov_bytes[u.start..u.end()]);
                }
            }
            if !found_meta {
                udta_children.extend_from_slice(&fresh_meta);
            }
            if let Some(term) = u_term {
                udta_children.extend_from_slice(&term);
            }
            children.extend_from_slice(&pack_box(b"udta", &udta_children)?);
        } else {
            children.extend_from_slice(&moov_bytes[child.start..child.end()]);
        }
    }
    if target_udtas.is_empty() {
        children.extend_from_slice(&pack_box(b"udta", &fresh_meta)?);
    }
    pack_box(b"moov", &children)
}

/// Read one `----` freeform UTF-8 tag from a `moov` box, or `None` if absent.
pub fn read_moov_freeform_tag(
    moov_bytes: &[u8],
    name: &str,
    mean: &str,
) -> Result<Option<String>> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Ok(None);
    }
    let top = iter_boxes(moov_bytes, 0, moov_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"moov" {
        return Ok(None);
    }
    let payload = top[0].payload_start();
    let end = top[0].end();
    let target_lower = clean_name.to_lowercase();
    let mut fallback: Option<String> = None;
    for child in iter_boxes(moov_bytes, payload, end)? {
        if child.kind != *b"udta" {
            continue;
        }
        let udta_boxes = match iter_boxes(moov_bytes, child.payload_start(), child.end()) {
            Ok(boxes) => boxes,
            Err(_) => continue,
        };
        for u in &udta_boxes {
            if u.kind != *b"meta" {
                continue;
            }
            let child_start = match meta_children_span(moov_bytes, u.payload_start(), u.end()) {
                Ok((_version_flags, start)) => start,
                Err(_) => continue,
            };
            let meta_boxes = match iter_boxes(moov_bytes, child_start, u.end()) {
                Ok(boxes) => boxes,
                Err(_) => continue,
            };
            for m in &meta_boxes {
                if m.kind != *b"ilst" {
                    continue;
                }
                let ilst_boxes = match iter_boxes(moov_bytes, m.payload_start(), m.end()) {
                    Ok(boxes) => boxes,
                    Err(_) => continue,
                };
                for i in &ilst_boxes {
                    if i.kind != *b"----" {
                        continue;
                    }
                    let (parsed_mean, parsed_name, values) =
                        match parse_freeform_atom(moov_bytes, i.payload_start(), i.end()) {
                            Ok(parsed) => parsed,
                            Err(_) => continue,
                        };
                    if parsed_mean != mean || values.is_empty() {
                        continue;
                    }
                    if parsed_name == clean_name {
                        return Ok(Some(values[0].clone()));
                    }
                    if parsed_name.to_lowercase() == target_lower && fallback.is_none() {
                        fallback = Some(values[0].clone());
                    }
                }
            }
        }
    }
    Ok(fallback)
}

/// Read one freeform tag from an MP4/M4A buffer without loading `mdat`.
pub fn read_mp4_freeform_tag_bytes(
    data: &[u8],
    name: &str,
    mean: &str,
) -> Result<Option<String>> {
    for child in iter_boxes(data, 0, data.len())? {
        if child.kind == *b"moov" {
            return read_moov_freeform_tag(&data[child.start..child.end()], name, mean);
        }
    }
    Ok(None)
}

/// Read one freeform tag from an MP4/M4A file without loading `mdat`.
pub fn read_mp4_freeform_tag_file(
    path: &std::path::Path,
    name: &str,
    mean: &str,
) -> Result<Option<String>> {
    for box_info in list_top_level_boxes_file(path)? {
        if box_info.kind == *b"moov" {
            if box_info.size > 64 * 1024 * 1024 {
                return Err(Error::new(format!(
                    "moov box is too large to read with bounded memory: size={}",
                    box_info.size
                )));
            }
            use std::io::{Read, Seek, SeekFrom};
            let mut handle = std::fs::File::open(path)
                .map_err(|e| Error::new(format!("open {}: {e}", path.display())))?;
            handle
                .seek(SeekFrom::Start(box_info.start as u64))
                .map_err(|e| Error::new(format!("seek {}: {e}", path.display())))?;
            let mut moov_bytes = vec![0u8; box_info.size];
            handle
                .read_exact(&mut moov_bytes)
                .map_err(|e| Error::new(format!("read moov: {e}")))?;
            return read_moov_freeform_tag(&moov_bytes, name, mean);
        }
    }
    Ok(None)
}/// Return true when `moov` appears before every `mdat` and `moof` box.
pub fn is_faststart_boxes(box_types: &[[u8; 4]]) -> bool {
    let Some(last_moov) = box_types.iter().rposition(|k| *k == *b"moov") else {
        return false;
    };
    let Some(first_media) = box_types
        .iter()
        .position(|k| *k == *b"mdat" || *k == *b"moof")
    else {
        return true;
    };
    last_moov < first_media
}

/// `(old_start, old_end, new_start)` mapping between original and rewritten layouts.
pub type OffsetMap = [(u64, u64, u64)];

fn translate_offset(old_offset: u64, offset_map: &[(u64, u64, u64)]) -> u64 {
    for &(old_start, old_end, new_start) in offset_map {
        if old_start <= old_offset && old_offset < old_end {
            return new_start + (old_offset - old_start);
        }
    }
    if let Some(&(old_start, old_end, new_start)) = offset_map.last() {
        if old_offset == old_end {
            return new_start + (old_end - old_start);
        }
    }
    old_offset
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    data.get(offset..offset + 4)
        .map(|s| u32::from_be_bytes(s.try_into().unwrap()))
        .ok_or_else(|| Error::new("truncated box payload"))
}

fn u64_at(data: &[u8], offset: usize) -> Result<u64> {
    data.get(offset..offset + 8)
        .map(|s| u64::from_be_bytes(s.try_into().unwrap()))
        .ok_or_else(|| Error::new("truncated box payload"))
}

/// Rewrite `stco`/`co64` chunk offsets inside a box tree; returns `(bytes, resized)`.
pub fn patch_moov_chunk_offsets(
    box_bytes: &[u8],
    offset_map: &[(u64, u64, u64)],
) -> Result<(Vec<u8>, bool)> {
    let top = iter_boxes(box_bytes, 0, box_bytes.len())?;
    if top.len() != 1 {
        return Ok((box_bytes.to_vec(), false));
    }
    let root = top[0];
    if root.kind == *b"stco" {
        let payload = &box_bytes[root.payload_start()..root.end()];
        if payload.len() < 8 {
            return Ok((box_bytes.to_vec(), false));
        }
        let count = u32_at(payload, 4)? as usize;
        if 8 + count * 4 > payload.len() {
            return Err(Error::new(format!("truncated stco table, count={count}")));
        }
        let new_offsets: Vec<u64> = (0..count)
            .map(|i| {
                u32_at(payload, 8 + i * 4)
                    .map(|v| translate_offset(v as u64, offset_map))
            })
            .collect::<Result<_>>()?;
        if new_offsets.iter().any(|&off| off > 0xFFFF_FFFF) {
            let mut out = payload[..8].to_vec();
            for off in &new_offsets {
                out.extend_from_slice(&off.to_be_bytes());
            }
            return Ok((pack_box(b"co64", &out)?, true));
        }
        let mut out = payload[..8].to_vec();
        for off in &new_offsets {
            out.extend_from_slice(&(*off as u32).to_be_bytes());
        }
        out.extend_from_slice(&payload[8 + count * 4..]);
        return Ok((pack_box(b"stco", &out)?, false));
    }
    if root.kind == *b"co64" {
        let payload = &box_bytes[root.payload_start()..root.end()];
        if payload.len() < 8 {
            return Ok((box_bytes.to_vec(), false));
        }
        let count = u32_at(payload, 4)? as usize;
        if 8 + count * 8 > payload.len() {
            return Err(Error::new(format!("truncated co64 table, count={count}")));
        }
        let mut out = payload[..8].to_vec();
        for i in 0..count {
            let old = u64_at(payload, 8 + i * 8)?;
            out.extend_from_slice(&translate_offset(old, offset_map).to_be_bytes());
        }
        out.extend_from_slice(&payload[8 + count * 8..]);
        return Ok((pack_box(b"co64", &out)?, false));
    }
    if !MOOV_OFFSET_CONTAINERS.contains(&root.kind) {
        return Ok((box_bytes.to_vec(), false));
    }
    let mut changed = false;
    let mut resized = false;
    let mut children: Vec<u8> = Vec::new();
    for child in iter_boxes(box_bytes, root.payload_start(), root.end())? {
        let raw_child = &box_bytes[child.start..child.end()];
        if MOOV_OFFSET_CONTAINERS.contains(&child.kind)
            || child.kind == *b"stco"
            || child.kind == *b"co64"
        {
            let (patched, child_resized) = patch_moov_chunk_offsets(raw_child, offset_map)?;
            if patched != raw_child {
                changed = true;
            }
            if child_resized {
                resized = true;
            }
            children.extend_from_slice(&patched);
        } else {
            children.extend_from_slice(raw_child);
        }
    }
    if !changed {
        return Ok((box_bytes.to_vec(), false));
    }
    Ok((pack_box(&root.kind, &children)?, resized))
}

/// Update absolute `base_data_offset` values in `moof/traf/tfhd` boxes if present.
pub fn patch_moof_base_offsets(moof_bytes: &[u8], offset_map: &[(u64, u64, u64)]) -> Result<Vec<u8>> {
    let top = iter_boxes(moof_bytes, 0, moof_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"moof" {
        return Ok(moof_bytes.to_vec());
    }
    let mut data = moof_bytes.to_vec();
    let moof = top[0];
    for traf in iter_boxes(moof_bytes, moof.payload_start(), moof.end())? {
        if traf.kind != *b"traf" {
            continue;
        }
        for tfhd in iter_boxes(moof_bytes, traf.payload_start(), traf.end())? {
            if tfhd.kind != *b"tfhd" {
                continue;
            }
            let payload = tfhd.payload_start();
            if tfhd.end() - payload < 16 {
                continue;
            }
            let flags = ((data[payload + 1] as u32) << 16)
                | ((data[payload + 2] as u32) << 8)
                | data[payload + 3] as u32;
            if flags & 0x000001 != 0 {
                let old_off = u64::from_be_bytes(data[payload + 8..payload + 16].try_into().unwrap());
                let new_off = translate_offset(old_off, offset_map);
                data[payload + 8..payload + 16].copy_from_slice(&new_off.to_be_bytes());
            }
        }
    }
    Ok(data)
}

/// Update `moof_offset` fields in `mfra/tfra` boxes when present.
pub fn patch_mfra_offsets(mfra_bytes: &[u8], offset_map: &[(u64, u64, u64)]) -> Result<Vec<u8>> {
    let top = iter_boxes(mfra_bytes, 0, mfra_bytes.len())?;
    if top.len() != 1 || top[0].kind != *b"mfra" {
        return Ok(mfra_bytes.to_vec());
    }
    let mut data = mfra_bytes.to_vec();
    let mfra = top[0];
    for tfra in iter_boxes(mfra_bytes, mfra.payload_start(), mfra.end())? {
        if tfra.kind != *b"tfra" {
            continue;
        }
        let payload = tfra.payload_start();
        let end = tfra.end();
        if end - payload < 16 {
            continue;
        }
        let version = data[payload];
        let sizes_word = u32::from_be_bytes(data[payload + 8..payload + 12].try_into().unwrap());
        let traf_sz = (((sizes_word >> 4) & 0x3) + 1) as usize;
        let trun_sz = (((sizes_word >> 2) & 0x3) + 1) as usize;
        let sample_sz = ((sizes_word & 0x3) + 1) as usize;
        let entry_count = u32::from_be_bytes(data[payload + 12..payload + 16].try_into().unwrap()) as usize;
        let mut pos = payload + 16;
        let field_width = if version == 1 { 8usize } else { 4 };
        let tail_width = traf_sz + trun_sz + sample_sz;
        for _ in 0..entry_count {
            if pos + field_width * 2 + tail_width > end {
                break;
            }
            let off_pos = pos + field_width;
            let old_off = if field_width == 8 {
                u64::from_be_bytes(data[off_pos..off_pos + 8].try_into().unwrap())
            } else {
                u32::from_be_bytes(data[off_pos..off_pos + 4].try_into().unwrap()) as u64
            };
            let new_off = translate_offset(old_off, offset_map);
            if field_width == 4 && new_off > 0xFFFF_FFFF {
                break;
            }
            if field_width == 8 {
                data[off_pos..off_pos + 8].copy_from_slice(&new_off.to_be_bytes());
            } else {
                data[off_pos..off_pos + 4].copy_from_slice(&(new_off as u32).to_be_bytes());
            }
            pos += field_width * 2 + tail_width;
        }
    }
    Ok(data)
}

/// In-memory remux: inject metadata and/or move `moov` ahead of `mdat`/`moof`.
pub fn remux_mp4_bytes(
    data: &[u8],
    metadata: Option<&TrackMetadata>,
    faststart: bool,
) -> Result<Vec<u8>> {
    let top = iter_boxes(data, 0, data.len())?;
    if top.is_empty() {
        return Ok(data.to_vec());
    }
    let Some(moov_idx) = top.iter().position(|b| b.kind == *b"moov") else {
        return Ok(data.to_vec());
    };
    let has_meta = metadata.map(|m| !m.is_empty()).unwrap_or(false);
    let kinds: Vec<[u8; 4]> = top.iter().map(|b| b.kind).collect();
    let already_faststart = is_faststart_boxes(&kinds);
    if !has_meta && (!faststart || already_faststart) {
        return Ok(data.to_vec());
    }
    let moov = top[moov_idx];
    let mut new_moov = data[moov.start..moov.end()].to_vec();
    if let Some(meta) = metadata.filter(|_| has_meta) {
        new_moov = upsert_moov_metadata(&new_moov, meta, 0)?;
    }

    let order: Vec<usize> = if faststart {
        let mut order: Vec<usize> = Vec::with_capacity(top.len());
        for idx in 0..top.len() {
            if idx != moov_idx
                && FASTSTART_HEAD_TYPES.contains(&top[idx].kind)
                && !order.contains(&idx)
            {
                order.push(idx);
            }
        }
        order.push(moov_idx);
        for idx in 0..top.len() {
            if idx != moov_idx && !order.contains(&idx) {
                order.push(idx);
            }
        }
        order
    } else {
        (0..top.len()).collect()
    };

    let build_offset_map = |moov_len: usize| -> Vec<(u64, u64, u64)> {
        let mut cursor = 0u64;
        let mut mapping = Vec::with_capacity(order.len());
        for &idx in &order {
            let b = top[idx];
            let b_len = if idx == moov_idx {
                moov_len as u64
            } else {
                b.size as u64
            };
            mapping.push((b.start as u64, (b.start + b.size) as u64, cursor));
            cursor += b_len;
        }
        mapping
    };

    let mut offset_map = build_offset_map(new_moov.len());
    let (mut patched_moov, resized) = patch_moov_chunk_offsets(&new_moov, &offset_map)?;
    if resized {
        offset_map = build_offset_map(patched_moov.len());
        (patched_moov, _) = patch_moov_chunk_offsets(&patched_moov, &offset_map)?;
    }

    let mut out: Vec<u8> = Vec::new();
    for &idx in &order {
        if idx == moov_idx {
            out.extend_from_slice(&patched_moov);
            continue;
        }
        let b = top[idx];
        let chunk = &data[b.start..b.end()];
        if b.kind == *b"moof" {
            out.extend_from_slice(&patch_moof_base_offsets(chunk, &offset_map)?);
        } else if b.kind == *b"mfra" {
            out.extend_from_slice(&patch_mfra_offsets(chunk, &offset_map)?);
        } else {
            out.extend_from_slice(chunk);
        }
    }
    Ok(out)
}

struct RawBox {
    kind: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

fn find_raw_box(data: &[u8], start: usize, end: usize, target: &[u8; 4]) -> Result<Option<RawBox>> {
    for b in iter_boxes(data, start, end)? {
        if b.kind == *target {
            return Ok(Some(RawBox {
                kind: b.kind,
                start: b.start,
                payload: b.payload_start(),
                end: b.end(),
            }));
        }
    }
    Ok(None)
}

fn classic_track_stbl(
    data: &[u8],
    trak_payload: usize,
    trak_end: usize,
) -> Result<Option<([u8; 4], RawBox)>> {
    let Some(mdia) = find_raw_box(data, trak_payload, trak_end, b"mdia")? else {
        return Ok(None);
    };
    let Some(hdlr) = find_raw_box(data, mdia.payload, mdia.end, b"hdlr")? else {
        return Ok(None);
    };
    if hdlr.payload + 12 > hdlr.end {
        return Ok(None);
    }
    let handler: [u8; 4] = data[hdlr.payload + 8..hdlr.payload + 12].try_into().unwrap();
    let Some(minf) = find_raw_box(data, mdia.payload, mdia.end, b"minf")? else {
        return Ok(None);
    };
    let Some(stbl) = find_raw_box(data, minf.payload, minf.end, b"stbl")? else {
        return Ok(None);
    };
    Ok(Some((handler, stbl)))
}

/// List 4CC media handler types in a non-fragmented MP4.
pub fn list_classic_track_handlers(data: &[u8]) -> Result<Vec<[u8; 4]>> {
    let Some(moov) = find_raw_box(data, 0, data.len(), b"moov")? else {
        return Err(Error::new("no moov box in classic media container"));
    };
    let mut handlers = Vec::new();
    for trak in iter_boxes(data, moov.payload, moov.end)? {
        if trak.kind != *b"trak" {
            continue;
        }
        if let Some((handler, _)) = classic_track_stbl(data, trak.payload_start(), trak.end())? {
            handlers.push(handler);
        }
    }
    Ok(handlers)
}

/// Extract `(file_offset, byte_size)` sample entries for a track handler.
pub fn list_classic_track_samples(data: &[u8], handler: [u8; 4]) -> Result<Vec<(usize, usize)>> {
    let Some(moov) = find_raw_box(data, 0, data.len(), b"moov")? else {
        return Err(Error::new("no moov box in classic media container"));
    };
    for trak in iter_boxes(data, moov.payload, moov.end)? {
        if trak.kind != *b"trak" {
            continue;
        }
        let Some((hd, stbl)) = classic_track_stbl(data, trak.payload_start(), trak.end())? else {
            continue;
        };
        if hd != handler {
            continue;
        }
        let stsz = find_raw_box(data, stbl.payload, stbl.end, b"stsz")?;
        let stsc = find_raw_box(data, stbl.payload, stbl.end, b"stsc")?;
        let stco = find_raw_box(data, stbl.payload, stbl.end, b"stco")?;
        let co64 = find_raw_box(data, stbl.payload, stbl.end, b"co64")?;
        let (Some(stsz), Some(stsc)) = (stsz, stsc) else {
            continue;
        };
        if stco.is_none() && co64.is_none() {
            continue;
        }
        let sample_size = u32_at(data, stsz.payload + 4)? as usize;
        let sample_count = u32_at(data, stsz.payload + 8)? as usize;
        let sizes: Vec<usize> = if sample_size != 0 {
            vec![sample_size; sample_count]
        } else {
            let mut sizes = Vec::with_capacity(sample_count);
            for i in 0..sample_count {
                sizes.push(u32_at(data, stsz.payload + 12 + i * 4)? as usize);
            }
            sizes
        };
        let chunks: Vec<u64> = if let Some(stco) = stco {
            let chunk_count = u32_at(data, stco.payload + 4)? as usize;
            (0..chunk_count)
                .map(|i| u32_at(data, stco.payload + 8 + i * 4).map(|v| v as u64))
                .collect::<Result<_>>()?
        } else {
            let co64 = co64.unwrap();
            let chunk_count = u32_at(data, co64.payload + 4)? as usize;
            (0..chunk_count)
                .map(|i| u64_at(data, co64.payload + 8 + i * 8))
                .collect::<Result<_>>()?
        };
        let stsc_count = u32_at(data, stsc.payload + 4)? as usize;
        if stsc_count == 0 {
            return Ok(Vec::new());
        }
        let mut entries: Vec<(u32, u32, u32)> = Vec::with_capacity(stsc_count);
        for i in 0..stsc_count {
            let base = stsc.payload + 8 + i * 12;
            entries.push((
                u32_at(data, base)?,
                u32_at(data, base + 4)?,
                u32_at(data, base + 8)?,
            ));
        }
        let mut samples = Vec::new();
        let mut sample_idx = 0usize;
        let mut ent_idx = 0usize;
        for (chunk_idx, &chunk_off) in chunks.iter().enumerate() {
            let chunk_num = (chunk_idx + 1) as u32;
            while ent_idx + 1 < entries.len() && chunk_num >= entries[ent_idx + 1].0 {
                ent_idx += 1;
            }
            let spc = entries[ent_idx].1 as usize;
            let mut off = chunk_off;
            for _ in 0..spc {
                if sample_idx >= sample_count {
                    break;
                }
                let sz = sizes[sample_idx] as u64;
                samples.push((off as usize, sz as usize));
                off += sz;
                sample_idx += 1;
            }
        }
        return Ok(samples);
    }
    Ok(Vec::new())
}

/// Decrypt Classic full-sample AES-128-CBC audio or subtitle samples in place.
pub fn decrypt_classic_audio_samples(
    buf: &mut [u8],
    samples: &[(usize, usize)],
    key: &[u8],
    iv: &[u8],
) -> Result<usize> {
    let mut decrypted = 0usize;
    for &(off, size) in samples {
        if off.checked_add(size).map(|e| e > buf.len()).unwrap_or(true) {
            return Err(Error::new(format!(
                "classic sample offset out of container bounds, offset={off}, size={size}"
            )));
        }
        let nblk = size / BLOCK * BLOCK;
        if nblk == 0 {
            continue;
        }
        let plain = aes128_cbc_decrypt_nopad(key, iv, &buf[off..off + nblk])?;
        buf[off..off + nblk].copy_from_slice(&plain);
        decrypted += 1;
    }
    Ok(decrypted)
}

/// Decrypt Classic video samples in place (offset 16, stride 512, 32-byte CBC chunks).
pub fn decrypt_classic_video_samples(
    buf: &mut [u8],
    samples: &[(usize, usize)],
    key: &[u8],
    iv: &[u8],
) -> Result<usize> {
    let mut decrypted = 0usize;
    for &(off, size) in samples {
        if off.checked_add(size).map(|e| e > buf.len()).unwrap_or(true) {
            return Err(Error::new(format!(
                "classic video sample offset out of container bounds, offset={off}, size={size}"
            )));
        }
        let mut chunks: Vec<(usize, usize)> = Vec::new();
        let mut pos = CLASSIC_VIDEO_OFFSET;
        while pos < size {
            let nblk = CLASSIC_VIDEO_CHUNK.min(size - pos) / BLOCK * BLOCK;
            if nblk > 0 {
                chunks.push((pos, nblk));
            }
            pos += CLASSIC_VIDEO_STRIDE;
        }
        if chunks.is_empty() {
            continue;
        }
        let mut ciphertext = Vec::new();
        for &(p, n) in &chunks {
            ciphertext.extend_from_slice(&buf[off + p..off + p + n]);
        }
        let plaintext = aes128_cbc_decrypt_nopad(key, iv, &ciphertext)?;
        let mut cursor = 0usize;
        for &(p, n) in &chunks {
            buf[off + p..off + p + n].copy_from_slice(&plaintext[cursor..cursor + n]);
            cursor += n;
        }
        decrypted += 1;
    }
    Ok(decrypted)
}

fn classic_sample_entry_children(
    buf: &[u8],
    handler: [u8; 4],
    entry_payload: usize,
    entry_end: usize,
) -> Vec<RawBox> {
    let mut candidates: Vec<usize> = Vec::new();
    if handler == *b"vide" {
        candidates.push(entry_payload + 78);
        candidates.push(entry_payload + 8);
    } else if handler == *b"soun" {
        if entry_payload + 28 <= entry_end {
            let version = u16::from_be_bytes(
                buf[entry_payload + 8..entry_payload + 10]
                    .try_into()
                    .unwrap(),
            );
            match version {
                0 => candidates.push(entry_payload + 28),
                1 => candidates.push(entry_payload + 44),
                2 => candidates.push(entry_payload + 64),
                _ => {}
            }
        }
        candidates.push(entry_payload + 8);
    } else {
        candidates.push(entry_payload + 8);
    }

    for child_start in candidates {
        if child_start > entry_end {
            continue;
        }
        let mut boxes: Vec<RawBox> = Vec::new();
        let mut pos = child_start;
        let mut valid = true;
        while pos < entry_end {
            if pos + 8 > entry_end {
                valid = false;
                break;
            }
            let mut b_size =
                u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as u64;
            let b_type: [u8; 4] = buf[pos + 4..pos + 8].try_into().unwrap();
            let hdr: usize;
            if b_size == 1 {
                if pos + 16 > entry_end {
                    valid = false;
                    break;
                }
                b_size = u64::from_be_bytes(buf[pos + 8..pos + 16].try_into().unwrap());
                hdr = 16;
            } else if b_size == 0 {
                b_size = (entry_end - pos) as u64;
                hdr = 8;
            } else {
                hdr = 8;
            }
            if b_size < hdr as u64 || b_size > (entry_end - pos) as u64 {
                valid = false;
                break;
            }
            if !b_type.iter().all(|&ch| (0x20..=0x7E).contains(&ch)) {
                valid = false;
                break;
            }
            boxes.push(RawBox {
                kind: b_type,
                start: pos,
                payload: pos + hdr,
                end: pos + b_size as usize,
            });
            pos += b_size as usize;
        }
        if valid && pos == entry_end && !boxes.is_empty() {
            return boxes;
        }
    }
    Vec::new()
}

/// Counts of sample-entry / sinf rewrites performed by [`patch_classic_codec_boxes`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchedCounts {
    pub mp4a: usize,
    pub avc1: usize,
    pub c608: usize,
    pub free: usize,
}

/// Patch Classic encrypted codec sample entries and `sinf` boxes inside `moov/.../stsd`.
pub fn patch_classic_codec_boxes(
    buf: &mut [u8],
    handlers: Option<&[[u8; 4]]>,
) -> Result<PatchedCounts> {
    let mut counts = PatchedCounts::default();
    let Some(moov) = find_raw_box(buf, 0, buf.len(), b"moov")? else {
        return Ok(counts);
    };
    let entry_map: [([u8; 4], [u8; 4]); 3] = [
        (*b"drms", *b"mp4a"),
        (*b"drmi", *b"avc1"),
        (*b"p608", *b"c608"),
    ];
    for trak in iter_boxes(buf, moov.payload, moov.end)? {
        if trak.kind != *b"trak" {
            continue;
        }
        let Some((handler, stbl)) =
            classic_track_stbl(buf, trak.payload_start(), trak.end())?
        else {
            continue;
        };
        if let Some(allowed) = handlers {
            if !allowed.contains(&handler) {
                continue;
            }
        }
        let Some(stsd) = find_raw_box(buf, stbl.payload, stbl.end, b"stsd")? else {
            continue;
        };
        if stsd.payload + 8 > stsd.end {
            continue;
        }
        let entry_count = u32_at(buf, stsd.payload + 4)? as usize;
        let mut seen_entries = 0usize;
        for entry in iter_boxes(buf, stsd.payload + 8, stsd.end)? {
            if seen_entries >= entry_count {
                break;
            }
            seen_entries += 1;
            if let Some((_, new_tag)) = entry_map.iter().find(|(k, _)| *k == entry.kind) {
                buf[entry.start + 4..entry.start + 8].copy_from_slice(new_tag);
                match new_tag {
                    b"mp4a" => counts.mp4a += 1,
                    b"avc1" => counts.avc1 += 1,
                    b"c608" => counts.c608 += 1,
                    _ => {}
                }
            }
            for child in classic_sample_entry_children(
                buf,
                handler,
                entry.payload_start(),
                entry.end(),
            ) {
                if child.kind == *b"sinf" {
                    buf[child.start + 4..child.start + 8].copy_from_slice(b"free");
                    counts.free += 1;
                }
            }
        }
    }
    Ok(counts)
}

/// Result of [`decrypt_classic_mp4`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassicDecryptStats {
    pub tracks_decrypted: BTreeMap<String, usize>,
    pub boxes_patched: PatchedCounts,
    pub total_bytes: usize,
}

/// Decrypt a non-fragmented Classic MP4/M4V/M4P container across audio, video, and subtitle tracks.
///
/// `keys_by_track` entries are `(track_name, key, iv)` where track_name is
/// `"audio"`, `"video"` or `"subtitle"`.
pub fn decrypt_classic_mp4(
    data: &[u8],
    keys_by_track: &[(&str, &[u8], &[u8])],
    patch_boxes: bool,
) -> Result<(Vec<u8>, ClassicDecryptStats)> {
    let mut buf = data.to_vec();
    let present_handlers = list_classic_track_handlers(&buf)?;
    let mut tracks_decrypted: BTreeMap<String, usize> = BTreeMap::new();
    let mut decrypted_handlers: Vec<[u8; 4]> = Vec::new();
    let track_handlers: [(&str, [u8; 4]); 3] = [
        ("audio", *b"soun"),
        ("video", *b"vide"),
        ("subtitle", *b"clcp"),
    ];
    for (track_name, handler) in track_handlers {
        if !present_handlers.contains(&handler) {
            continue;
        }
        let Some((_, key, iv)) = keys_by_track.iter().find(|(name, _, _)| *name == track_name)
        else {
            continue;
        };
        let samples = list_classic_track_samples(&buf, handler)?;
        if !decrypted_handlers.contains(&handler) {
            decrypted_handlers.push(handler);
        }
        if samples.is_empty() {
            tracks_decrypted.insert(track_name.to_owned(), 0);
            continue;
        }
        let count = if track_name == "video" {
            decrypt_classic_video_samples(&mut buf, &samples, key, iv)?
        } else {
            decrypt_classic_audio_samples(&mut buf, &samples, key, iv)?
        };
        tracks_decrypted.insert(track_name.to_owned(), count);
    }
    if tracks_decrypted.is_empty() {
        let handlers: Vec<String> = present_handlers
            .iter()
            .map(|h| String::from_utf8_lossy(h).into_owned())
            .collect();
        let provided: Vec<&str> = keys_by_track.iter().map(|(name, _, _)| *name).collect();
        return Err(Error::new(format!(
            "no matching encrypted tracks decrypted in classic container; handlers={handlers:?} provided={provided:?}"
        )));
    }
    let patched = if patch_boxes {
        patch_classic_codec_boxes(&mut buf, Some(&decrypted_handlers))?
    } else {
        PatchedCounts::default()
    };
    let stats = ClassicDecryptStats {
        tracks_decrypted,
        boxes_patched: patched,
        total_bytes: buf.len(),
    };
    Ok((buf, stats))
}
