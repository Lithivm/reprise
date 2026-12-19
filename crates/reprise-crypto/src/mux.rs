//! Pure dual-track (video + audio) fragmented MP4 muxer for MV output.
//!
//! Rust port of hiro/mux.py (AGPL-3.0, reimplemented). Both inputs are
//! already-decrypted fragmented MP4s (init segment plus moof/mdat fragments).
//! The merged output keeps every fragment intact except for the traf tfhd
//! track_ID, which is renumbered (video to 1, audio to 2); fragments are
//! interleaved by decode time and each stream tfdt is rebased to start at
//! zero. No ffmpeg, no re-encode.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::defrag::{children, find_child, patch_mvhd_duration, parse_mvhd, read_uint, trak_timescale, trak_track_id};
use crate::error::{Error, Result};
use crate::media::{find_path, iter_boxes};
use crate::mp4::pack_box;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn split_moov(moov: &[u8]) -> Result<(Option<Vec<u8>>, Vec<Vec<u8>>, Option<Vec<u8>>, Vec<Vec<u8>>)> {
    let mut mvhd = None;
    let mut traks = Vec::new();
    let mut mvex = None;
    let mut rest = Vec::new();
    for span in children(moov) {
        let raw = moov[span.start..span.end].to_vec();
        if span.kind == *b"mvhd" {
            mvhd = Some(raw);
        } else if span.kind == *b"trak" {
            traks.push(raw);
        } else if span.kind == *b"mvex" {
            mvex = Some(raw);
        } else {
            rest.push(raw);
        }
    }
    Ok((mvhd, traks, mvex, rest))
}

fn patch_tkhd_track_id(trak: &[u8], new_id: u32) -> Vec<u8> {
    let Some(span) = find_child(trak, b"tkhd") else {
        return trak.to_vec();
    };
    let mut data = trak.to_vec();
    let payload = span.payload;
    let version = data[payload];
    let off = payload + if version == 1 { 20 } else { 12 };
    if off + 4 > data.len() {
        return data;
    }
    data[off..off + 4].copy_from_slice(&new_id.to_be_bytes());
    data
}

fn patch_trex_track_id(mvex: &[u8], old_id: u32, new_id: u32) -> Vec<u8> {
    let mut data = mvex.to_vec();
    for span in children(mvex) {
        if span.kind != *b"trex" {
            continue;
        }
        let payload = span.payload;
        if let Some(track_id) = read_uint(&data, payload + 4, 4) {
            if track_id as u32 == old_id {
                data[payload + 4..payload + 8].copy_from_slice(&new_id.to_be_bytes());
            }
        }
    }
    data
}

fn trex_boxes(mvex: &[u8]) -> Vec<Vec<u8>> {
    children(mvex)
        .into_iter()
        .filter(|span| span.kind == *b"trex")
        .map(|span| mvex[span.start..span.end].to_vec())
        .collect()
}

fn patch_moof_track_id(moof: &[u8], old_id: u32, new_id: u32) -> Vec<u8> {
    let mut data = moof.to_vec();
    for traf_span in children(moof) {
        if traf_span.kind != *b"traf" {
            continue;
        }
        let traf_start = traf_span.start;
        let traf = &moof[traf_start..traf_span.end];
        for child in children(traf) {
            if child.kind != *b"tfhd" {
                continue;
            }
            let absolute = traf_start + child.payload;
            if let Some(track_id) = read_uint(&data, absolute + 4, 4) {
                if track_id as u32 == old_id && absolute + 8 <= data.len() {
                    data[absolute + 4..absolute + 8].copy_from_slice(&new_id.to_be_bytes());
                }
            }
        }
    }
    data
}

fn fragment_tfdt(fragment: &[u8]) -> Option<u64> {
    let moof_span = find_child(fragment, b"moof")?;
    let moof = &fragment[moof_span.start..moof_span.end];
    for traf_span in children(moof) {
        if traf_span.kind != *b"traf" {
            continue;
        }
        let traf = &moof[traf_span.start..traf_span.end];
        for child in children(traf) {
            if child.kind != *b"tfdt" {
                continue;
            }
            let payload = &traf[child.payload..child.end];
            if payload.is_empty() {
                continue;
            }
            let version = payload[0];
            if version == 1 {
                return read_uint(payload, 4, 8);
            }
            return read_uint(payload, 4, 4);
        }
    }
    None
}

/// Split a fragmented MP4 into its init segment and its moof+mdat fragments.
pub fn split_init_fragments(data: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>)> {
    let boxes = iter_boxes(data, 0, data.len())?;
    let mut moov_end = None;
    for b in &boxes {
        if b.kind == *b"moov" {
            moov_end = Some(b.end());
            break;
        }
    }
    let Some(moov_end) = moov_end else {
        return Err(Error::new("fragmented input has no moov box"));
    };
    let init = data[..moov_end].to_vec();
    let mut fragments = Vec::new();
    let mut index = 0usize;
    while index < boxes.len() {
        let box_type = boxes[index].kind;
        let start = boxes[index].start;
        let end = boxes[index].end();
        if box_type == *b"moof" {
            let mut fragment_end = end;
            if index + 1 < boxes.len() && boxes[index + 1].kind == *b"mdat" {
                fragment_end = boxes[index + 1].end();
                index += 2;
            } else {
                index += 1;
            }
            fragments.push(data[start..fragment_end].to_vec());
            continue;
        }
        index += 1;
    }
    if fragments.is_empty() {
        return Err(Error::new("fragmented input has no moof/mdat fragments"));
    }
    Ok((init, fragments))
}

fn find_moov(data: &[u8]) -> Result<Vec<u8>> {
    for b in iter_boxes(data, 0, data.len())? {
        if b.kind == *b"moov" {
            return Ok(data[b.start..b.end()].to_vec());
        }
    }
    Err(Error::new("fragmented input has no moov box"))
}

/// Result of merging video/audio init `moov` boxes.
#[derive(Debug, Clone)]
pub struct MergedMoov {
    pub ftyp: Vec<u8>,
    pub moov: Vec<u8>,
    /// Original (pre-renumber) video track id.
    pub video_track_id: u32,
    /// Original (pre-renumber) audio track id.
    pub audio_track_id: u32,
    pub video_timescale: u64,
    pub audio_timescale: u64,
}

/// Merge video/audio init moov boxes; renumber track ids and compute duration.
pub fn build_merged_moov(
    video_init: &[u8],
    audio_init: &[u8],
    video_track_id: u32,
    audio_track_id: u32,
) -> Result<MergedMoov> {
    let mut ftyp = Vec::new();
    for b in iter_boxes(video_init, 0, video_init.len())? {
        if b.kind == *b"ftyp" && ftyp.is_empty() {
            ftyp = video_init[b.start..b.end()].to_vec();
            break;
        }
    }
    if ftyp.is_empty() {
        return Err(Error::new("video init has no ftyp box"));
    }
    let vmoov = find_moov(video_init)?;
    let amoov = find_moov(audio_init)?;
    let (v_mvhd, v_traks, v_mvex, v_rest) = split_moov(&vmoov)?;
    let (_a_mvhd, a_traks, a_mvex, _a_rest) = split_moov(&amoov)?;
    if v_mvhd.is_none() || v_traks.is_empty() || a_traks.is_empty() {
        return Err(Error::new("mux needs one video trak, one audio trak and a video mvhd"));
    }
    let v_old = trak_track_id(&v_traks[0]);
    let a_old = trak_track_id(&a_traks[0]);
    let trak_v = patch_tkhd_track_id(&v_traks[0], video_track_id);
    let trak_a = patch_tkhd_track_id(&a_traks[0], audio_track_id);
    let mvex: Option<Vec<u8>> = if let Some(v_mvex) = &v_mvex {
        let v_patched = patch_trex_track_id(v_mvex, v_old, video_track_id);
        let mut trex_children = trex_boxes(&v_patched);
        if let Some(a_mvex) = &a_mvex {
            let a_patched = patch_trex_track_id(a_mvex, a_old, audio_track_id);
            trex_children.extend(trex_boxes(&a_patched));
        }
        Some(pack_box(b"mvex", &trex_children.concat())?)
    } else if let Some(a_mvex) = &a_mvex {
        Some(patch_trex_track_id(a_mvex, a_old, audio_track_id))
    } else {
        None
    };
    let (v_ts, v_dur) = parse_mvhd(&vmoov)?;
    let (a_ts, a_dur) = parse_mvhd(&amoov)?;
    let mut new_dur = v_dur;
    if v_ts != 0 && a_ts != 0 {
        let scaled = (a_dur as f64 * v_ts as f64 / a_ts as f64) as u64;
        new_dur = v_dur.max(scaled);
    }
    let mvhd = patch_mvhd_duration(&v_mvhd.unwrap(), new_dur)?;
    let mut payload = mvhd;
    payload.extend_from_slice(&trak_v);
    payload.extend_from_slice(&trak_a);
    if let Some(mvex) = &mvex {
        payload.extend_from_slice(mvex);
    }
    for child in &v_rest {
        payload.extend_from_slice(child);
    }
    let moov = pack_box(b"moov", &payload)?;
    Ok(MergedMoov {
        ftyp,
        moov,
        video_track_id: v_old,
        audio_track_id: a_old,
        video_timescale: if trak_timescale(&trak_v) == 0 { 90000 } else { trak_timescale(&trak_v) },
        audio_timescale: if trak_timescale(&trak_a) == 0 { 48000 } else { trak_timescale(&trak_a) },
    })
}

/// Subtract `base_decode_time` from `tfdt` and `sidx` timestamps in one fMP4
/// segment; returns the rebased segment and the resolved base.
///
/// Rust port of hiro/radio.py `rebase_fragment_timestamps` (kept here because
/// mux needs it; the radio recorder reuses it from `reprise_crypto::mux`).
pub fn rebase_fragment_timestamps(
    segment: &[u8],
    base_decode_time: Option<u64>,
) -> Result<(Vec<u8>, Option<u64>)> {
    let mut buf = segment.to_vec();
    let mut resolved_base = base_decode_time;

    for top in iter_boxes(segment, 0, segment.len())? {
        if top.kind != *b"moof" {
            continue;
        }
        let moof_slice = &segment[top.start..top.end()];
        for (tfdt_start, tfdt_end) in find_path(moof_slice, &[*b"moof", *b"traf", *b"tfdt"])? {
            let abs_payload = top.start + tfdt_start;
            if tfdt_end - tfdt_start < 8 || abs_payload >= buf.len() {
                continue;
            }
            let version = buf[abs_payload];
            if version == 1 && tfdt_end - tfdt_start >= 12 && abs_payload + 12 <= buf.len() {
                let mut orig_bytes = [0u8; 8];
                orig_bytes.copy_from_slice(&buf[abs_payload + 4..abs_payload + 12]);
                let orig = u64::from_be_bytes(orig_bytes);
                if resolved_base.is_none() {
                    resolved_base = Some(orig);
                }
                let rebased = orig.saturating_sub(resolved_base.unwrap());
                buf[abs_payload + 4..abs_payload + 12].copy_from_slice(&rebased.to_be_bytes());
            } else if version == 0 && tfdt_end - tfdt_start >= 8 && abs_payload + 8 <= buf.len() {
                let orig = read_uint(&buf, abs_payload + 4, 4).unwrap_or(0);
                if resolved_base.is_none() {
                    resolved_base = Some(orig);
                }
                let rebased = orig.saturating_sub(resolved_base.unwrap());
                buf[abs_payload + 4..abs_payload + 8]
                    .copy_from_slice(&(rebased as u32).to_be_bytes());
            }
        }
    }

    if let Some(base) = resolved_base {
        for top in iter_boxes(segment, 0, segment.len())? {
            if top.kind != *b"sidx" {
                continue;
            }
            let payload_len = top.end() - top.payload_start();
            if payload_len < 16 {
                continue;
            }
            let version = buf[top.payload_start()];
            let ept_off = top.payload_start() + 12;
            if version == 1 && payload_len >= 20 && ept_off + 8 <= buf.len() {
                let mut orig_bytes = [0u8; 8];
                orig_bytes.copy_from_slice(&buf[ept_off..ept_off + 8]);
                let orig = u64::from_be_bytes(orig_bytes);
                let rebased = orig.saturating_sub(base);
                buf[ept_off..ept_off + 8].copy_from_slice(&rebased.to_be_bytes());
            } else if version == 0 && payload_len >= 16 && ept_off + 4 <= buf.len() {
                let orig = read_uint(&buf, ept_off, 4).unwrap_or(0);
                let rebased = orig.saturating_sub(base);
                buf[ept_off..ept_off + 4].copy_from_slice(&(rebased as u32).to_be_bytes());
            }
        }
    }

    Ok((buf, resolved_base))
}

#[derive(Clone, Copy)]
struct StoreEntry {
    time_sec: f64,
    kind: u8,
    offset: u64,
    length: usize,
    timescale: u64,
}

/// Disk-backed store of renumbered fragments, sorted by decode time on read.
pub struct FragmentStore {
    handle: File,
    entries: Vec<StoreEntry>,
}

impl FragmentStore {
    pub fn create(temp_path: &Path) -> Result<Self> {
        let handle = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(temp_path)
            .map_err(|e| Error::new(format!("open {}: {e}", temp_path.display())))?;
        Ok(Self {
            handle,
            entries: Vec::new(),
        })
    }

    /// Append a renumbered fragment with its decode time and timescale.
    pub fn add(&mut self, kind: u8, fragment: &[u8], time_sec: f64, timescale: u64) -> Result<()> {
        let offset = self
            .handle
            .stream_position()
            .map_err(|e| Error::new(format!("tell: {e}")))?;
        self.handle
            .write_all(fragment)
            .map_err(|e| Error::new(format!("write fragment: {e}")))?;
        self.entries.push(StoreEntry {
            time_sec,
            kind,
            offset,
            length: fragment.len(),
            timescale,
        });
        Ok(())
    }

    fn read_at(&mut self, offset: u64, length: usize) -> Result<Vec<u8>> {
        self.handle
            .seek(SeekFrom::Start(offset))
            .map_err(|e| Error::new(format!("seek: {e}")))?;
        let mut buf = vec![0u8; length];
        self.handle
            .read_exact(&mut buf)
            .map_err(|e| Error::new(format!("read fragment: {e}")))?;
        Ok(buf)
    }

    /// Rebase every stored fragment tfdt so each stream starts at zero.
    pub fn normalize_timestamps(&mut self) -> Result<()> {
        let mut minima: HashMap<u8, u64> = HashMap::new();
        for entry in self.entries.clone() {
            let data = self.read_at(entry.offset, entry.length)?;
            let Some(tfdt) = fragment_tfdt(&data) else {
                continue;
            };
            let current = minima.get(&entry.kind).copied();
            if current.is_none() || tfdt < current.unwrap() {
                minima.insert(entry.kind, tfdt);
            }
        }
        let mut updated = Vec::with_capacity(self.entries.len());
        for entry in self.entries.clone() {
            let mut time_sec = entry.time_sec;
            let mut length = entry.length;
            if let Some(&base) = minima.get(&entry.kind) {
                if base != 0 {
                    let data = self.read_at(entry.offset, entry.length)?;
                    let (rebased, _resolved) = rebase_fragment_timestamps(&data, Some(base))?;
                    length = rebased.len();
                    if let Some(tfdt) = fragment_tfdt(&rebased) {
                        if entry.timescale != 0 {
                            time_sec = tfdt as f64 / entry.timescale as f64;
                        }
                    }
                    self.handle
                        .seek(SeekFrom::Start(entry.offset))
                        .map_err(|e| Error::new(format!("seek: {e}")))?;
                    self.handle
                        .write_all(&rebased)
                        .map_err(|e| Error::new(format!("write rebased: {e}")))?;
                }
            }
            updated.push(StoreEntry {
                time_sec,
                kind: entry.kind,
                offset: entry.offset,
                length,
                timescale: entry.timescale,
            });
        }
        self.entries = updated;
        Ok(())
    }

    /// `(kind, fragment bytes)` in decode-time order (video first on ties).
    pub fn sorted_fragments(&mut self) -> Result<Vec<(u8, Vec<u8>)>> {
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by(|&a, &b| {
            let ea = &self.entries[a];
            let eb = &self.entries[b];
            ea.time_sec
                .partial_cmp(&eb.time_sec)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(ea.kind.cmp(&eb.kind))
        });
        let mut out = Vec::with_capacity(order.len());
        for idx in order {
            let entry = self.entries[idx];
            out.push((entry.kind, self.read_at(entry.offset, entry.length)?));
        }
        Ok(out)
    }
}

fn write_stream(ftyp: &[u8], moov: &[u8], store: &mut FragmentStore, out_path: &Path) -> Result<()> {
    let mut handle = File::create(out_path)
        .map_err(|e| Error::new(format!("create {}: {e}", out_path.display())))?;
    handle
        .write_all(ftyp)
        .map_err(|e| Error::new(format!("write ftyp: {e}")))?;
    handle
        .write_all(moov)
        .map_err(|e| Error::new(format!("write moov: {e}")))?;
    for (_kind, fragment) in store.sorted_fragments()? {
        handle
            .write_all(&fragment)
            .map_err(|e| Error::new(format!("write fragment: {e}")))?;
    }
    handle.flush().map_err(|e| Error::new(format!("flush: {e}")))?;
    Ok(())
}

/// Write a merged fragmented MP4 from a pre-populated, renumbered store.
pub fn mux_mv_streamed(
    video_init: &[u8],
    audio_init: &[u8],
    store: &mut FragmentStore,
    out_path: &Path,
    video_track_id: u32,
    audio_track_id: u32,
) -> Result<()> {
    let merged = build_merged_moov(video_init, audio_init, video_track_id, audio_track_id)?;
    write_stream(&merged.ftyp, &merged.moov, store, out_path)
}

/// Fragment counts produced by [`mux_av_fmp4_files`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MuxCounts {
    pub video_fragments: usize,
    pub audio_fragments: usize,
}

/// In-memory merge (small MVs): return the merged fragmented MP4 bytes.
pub fn mux_mv(
    video_init: &[u8],
    audio_init: &[u8],
    video_frags: &[Vec<u8>],
    audio_frags: &[Vec<u8>],
    video_track_id: u32,
    audio_track_id: u32,
) -> Result<Vec<u8>> {
    let merged = build_merged_moov(video_init, audio_init, video_track_id, audio_track_id)?;
    let mut entries: Vec<(f64, u8, Vec<u8>)> = Vec::new();
    for fragment in video_frags {
        let renumbered = patch_moof_track_id(fragment, merged.video_track_id, video_track_id);
        let time = fragment_tfdt(&renumbered).unwrap_or(0) as f64 / merged.video_timescale as f64;
        entries.push((time, 0, renumbered));
    }
    for fragment in audio_frags {
        let renumbered = patch_moof_track_id(fragment, merged.audio_track_id, audio_track_id);
        let time = fragment_tfdt(&renumbered).unwrap_or(0) as f64 / merged.audio_timescale as f64;
        entries.push((time, 1, renumbered));
    }
    entries.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.1.cmp(&b.1))
    });
    let mut out = merged.ftyp;
    out.extend_from_slice(&merged.moov);
    for (_time, _kind, fragment) in entries {
        out.extend_from_slice(&fragment);
    }
    Ok(out)
}

/// Mux two decrypted fragmented MP4 files into one fragmented MP4 on disk.
pub fn mux_av_fmp4_files(
    video_path: &Path,
    audio_path: &Path,
    out_path: &Path,
    video_track_id: u32,
    audio_track_id: u32,
    temp_dir: Option<&Path>,
) -> Result<MuxCounts> {
    let video_data = std::fs::read(video_path)
        .map_err(|e| Error::new(format!("read {}: {e}", video_path.display())))?;
    let audio_data = std::fs::read(audio_path)
        .map_err(|e| Error::new(format!("read {}: {e}", audio_path.display())))?;
    let (v_init, v_frags) = split_init_fragments(&video_data)?;
    let (a_init, a_frags) = split_init_fragments(&audio_data)?;
    let merged = build_merged_moov(&v_init, &a_init, video_track_id, audio_track_id)?;
    let temp_root = temp_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let dir = temp_root.join(format!(
        "reprise_mux_{}_{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::new(format!("create temp dir: {e}")))?;
    let result = (|| -> Result<MuxCounts> {
        let mut store = FragmentStore::create(&dir.join("fragments.bin"))?;
        for fragment in &v_frags {
            let renumbered = patch_moof_track_id(fragment, merged.video_track_id, video_track_id);
            let time = fragment_tfdt(&renumbered).unwrap_or(0) as f64 / merged.video_timescale as f64;
            store.add(0, &renumbered, time, merged.video_timescale)?;
        }
        for fragment in &a_frags {
            let renumbered = patch_moof_track_id(fragment, merged.audio_track_id, audio_track_id);
            let time = fragment_tfdt(&renumbered).unwrap_or(0) as f64 / merged.audio_timescale as f64;
            store.add(1, &renumbered, time, merged.audio_timescale)?;
        }
        store.normalize_timestamps()?;
        write_stream(&merged.ftyp, &merged.moov, &mut store, out_path)?;
        Ok(MuxCounts {
            video_fragments: v_frags.len(),
            audio_fragments: a_frags.len(),
        })
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}