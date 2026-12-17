//! Bounded-memory finalization of progressive M4A files.
//!
//! Rust port of hiro/media_pipeline.py's `finalize_m4a_file` and
//! `_defragment_in_place`: optional progressive defrag, faststart reordering,
//! metadata upsert, and tfhd/mfra offset patching with a streaming copy.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::defrag::{defragment_file, FASTSTART_FREE_PADDING_BYTES};
use crate::error::{Error, Result};
use crate::mp4::{
    is_faststart_boxes, patch_mfra_offsets, patch_moof_base_offsets, patch_moov_chunk_offsets,
    upsert_moov_metadata, TrackMetadata,
};

pub const MAX_MOOV_BYTES: u64 = 64 * 1024 * 1024;
const TAG_COPY_CHUNK: usize = 8 * 1024;
const FASTSTART_HEAD_TYPES: [[u8; 4]; 2] = [*b"ftyp", *b"pdin"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopLevelBox {
    pub kind: [u8; 4],
    pub start: u64,
    pub size: u64,
}

fn io_error(context: &str, err: std::io::Error) -> Error {
    Error::new(format!("{context}: {err}"))
}

fn kind_name(kind: &[u8; 4]) -> String {
    String::from_utf8_lossy(kind).into_owned()
}

fn part_path(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "out".into());
    name.push(suffix);
    target.with_file_name(name)
}

fn read_upto(file: &mut File, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_error("read box", e)),
        }
    }
    Ok(filled)
}

fn read_exact_len(file: &mut File, len: usize, what: &str) -> Result<Vec<u8>> {
    let mut data = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        let n = read_upto(file, &mut data[filled..])?;
        if n == 0 {
            return Err(Error::new(format!("unexpected EOF while reading {what} box")));
        }
        filled += n;
    }
    Ok(data)
}

/// List top-level boxes from a file without reading their payloads.
pub fn list_top_level_boxes_file(path: &Path) -> Result<Vec<TopLevelBox>> {
    let mut file = File::open(path).map_err(|e| io_error("open source", e))?;
    let file_size = file
        .metadata()
        .map_err(|e| io_error("stat source", e))?
        .len();
    let mut boxes = Vec::new();
    let mut offset = 0u64;
    let mut hdr = [0u8; 8];
    while offset + 8 <= file_size {
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| io_error("seek source", e))?;
        if read_upto(&mut file, &mut hdr)? < 8 {
            break;
        }
        let mut size = u32::from_be_bytes(hdr[..4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = hdr[4..8].try_into().unwrap();
        let header = if size == 1 {
            let mut ext = [0u8; 8];
            if read_upto(&mut file, &mut ext)? < 8 {
                return Err(Error::new(format!(
                    "truncated extended box header, box={}, offset={offset}",
                    kind_name(&kind)
                )));
            }
            size = u64::from_be_bytes(ext);
            16
        } else if size == 0 {
            file_size - offset
        } else {
            8
        };
        if size < header || offset.checked_add(size).is_none_or(|end| end > file_size) {
            return Err(Error::new(format!(
                "malformed box, box={}, offset={offset}, size={size}",
                kind_name(&kind)
            )));
        }
        boxes.push(TopLevelBox {
            kind,
            start: offset,
            size,
        });
        offset += size;
    }
    Ok(boxes)
}

/// Convert a fragmented file to progressive in place when it contains `moof`.
pub fn defragment_in_place(
    target: &Path,
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    fsync: bool,
) -> Result<bool> {
    let top = list_top_level_boxes_file(target)?;
    if !top.iter().any(|b| b.kind == *b"moof") {
        return Ok(false);
    }
    let temporary = part_path(target, ".defrag.part");
    let result = (|| -> Result<()> {
        defragment_file(
            target,
            &temporary,
            true,
            metadata,
            faststart,
            if faststart {
                FASTSTART_FREE_PADDING_BYTES
            } else {
                0
            },
            fsync,
        )?;
        std::fs::rename(&temporary, target).map_err(|e| io_error("replace output", e))
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    Ok(true)
}

/// Stream-remux an MP4/M4A file in place with faststart, metadata, and/or progressive defrag.
pub fn finalize_m4a_file(
    path: &Path,
    metadata: Option<&TrackMetadata>,
    faststart: bool,
    progressive: bool,
    fsync: bool,
) -> Result<()> {
    let has_meta = metadata.is_some_and(|m| !m.is_empty());
    if progressive
        && defragment_in_place(
            path,
            if has_meta { metadata } else { None },
            faststart,
            fsync,
        )?
    {
        return Ok(());
    }
    let top = list_top_level_boxes_file(path)?;
    if top.is_empty() {
        return Ok(());
    }
    let Some(moov_idx) = top.iter().position(|b| b.kind == *b"moov") else {
        return Ok(());
    };
    let moov = top[moov_idx];
    if moov.size > MAX_MOOV_BYTES {
        return Err(Error::new(format!(
            "moov box is too large to rewrite with bounded memory, size={}, limit={MAX_MOOV_BYTES}",
            moov.size
        )));
    }
    let kinds: Vec<[u8; 4]> = top.iter().map(|b| b.kind).collect();
    let already_faststart = is_faststart_boxes(&kinds);
    if !has_meta && (!faststart || already_faststart) {
        return Ok(());
    }

    let mut new_moov = {
        let mut src = File::open(path).map_err(|e| io_error("open source", e))?;
        src.seek(SeekFrom::Start(moov.start))
            .map_err(|e| io_error("seek source", e))?;
        read_exact_len(&mut src, moov.size as usize, "moov")?
    };
    if has_meta {
        let metadata = metadata.expect("has_meta implies metadata");
        new_moov = upsert_moov_metadata(&new_moov, metadata, 0)?;
    }

    let order: Vec<usize> = if faststart {
        let is_head = |kind: &[u8; 4]| FASTSTART_HEAD_TYPES.contains(kind);
        let mut head = Vec::new();
        let mut tail = Vec::new();
        for (idx, b) in top.iter().enumerate() {
            if idx == moov_idx {
                continue;
            }
            if is_head(&b.kind) {
                head.push(idx);
            } else {
                tail.push(idx);
            }
        }
        head.push(moov_idx);
        head.extend(tail);
        head
    } else {
        (0..top.len()).collect()
    };

    let build_offset_map = |moov_len: u64| -> Vec<(u64, u64, u64)> {
        let mut cursor = 0u64;
        let mut mapping = Vec::with_capacity(order.len());
        for &idx in &order {
            let b = top[idx];
            let b_len = if idx == moov_idx { moov_len } else { b.size };
            mapping.push((b.start, b.start + b.size, cursor));
            cursor += b_len;
        }
        mapping
    };

    let mut offset_map = build_offset_map(new_moov.len() as u64);
    let (mut patched_moov, resized) = patch_moov_chunk_offsets(&new_moov, &offset_map)?;
    if resized {
        offset_map = build_offset_map(patched_moov.len() as u64);
        (patched_moov, _) = patch_moov_chunk_offsets(&patched_moov, &offset_map)?;
    }

    let tmp = part_path(path, ".mux.part");
    let result = (|| -> Result<()> {
        let mut src = File::open(path).map_err(|e| io_error("open source", e))?;
        let mut dst = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|e| io_error("open output", e))?;
        for &idx in &order {
            if idx == moov_idx {
                dst.write_all(&patched_moov)
                    .map_err(|e| io_error("write moov", e))?;
                continue;
            }
            let b = top[idx];
            src.seek(SeekFrom::Start(b.start))
                .map_err(|e| io_error("seek source", e))?;
            if b.kind == *b"moof" || b.kind == *b"mfra" {
                let size = usize::try_from(b.size)
                    .map_err(|_| Error::new(format!("box too large: {}", b.size)))?;
                let raw = read_exact_len(&mut src, size, &kind_name(&b.kind))?;
                let patched = if b.kind == *b"moof" {
                    patch_moof_base_offsets(&raw, &offset_map)?
                } else {
                    patch_mfra_offsets(&raw, &offset_map)?
                };
                dst.write_all(&patched)
                    .map_err(|e| io_error("write box", e))?;
            } else {
                let mut remaining = b.size;
                let mut buf = [0u8; TAG_COPY_CHUNK];
                while remaining > 0 {
                    let want = remaining.min(TAG_COPY_CHUNK as u64) as usize;
                    let n = read_upto(&mut src, &mut buf[..want])?;
                    if n == 0 {
                        return Err(Error::new(format!(
                            "unexpected EOF while remuxing box, box={}",
                            kind_name(&b.kind)
                        )));
                    }
                    dst.write_all(&buf[..n])
                        .map_err(|e| io_error("write box", e))?;
                    remaining -= n as u64;
                }
            }
        }
        dst.flush().map_err(|e| io_error("flush output", e))?;
        if fsync {
            dst.sync_all().map_err(|e| io_error("sync output", e))?;
        }
        drop(dst);
        drop(src);
        std::fs::rename(&tmp, path).map_err(|e| io_error("replace output", e))
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}
