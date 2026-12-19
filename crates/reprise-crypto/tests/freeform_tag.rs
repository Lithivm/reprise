//! 对照 hiro/media_pipeline.py `write_mp4_freeform_tag`：freeform 标签原地
//! upsert（零偏移吸收 / 追加 free 盒 / 流式 remux 回退），以及 no-op、
//! 幂等、无 moov 报错等边界。

use std::fs;
use std::path::Path;

use reprise_crypto::mp4::{read_mp4_freeform_tag_file, FREE_FORM_MEAN, MP4_ALAC_BROKEN_KEY};
use reprise_crypto::pipeline::{list_top_level_boxes_file, write_mp4_freeform_tag};

fn box_of(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("reprise-freeform-tag-tests");
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write fixture");
    path
}

fn mdat_payload() -> Vec<u8> {
    (0..512u32).map(|i| (i % 251) as u8).collect()
}

/// ftyp + moov + mdat（无 free 盒 → 触发 remux 回退）。
fn plain_mp4() -> Vec<u8> {
    let mut out = box_of(b"ftyp", b"isom");
    out.extend_from_slice(&box_of(b"moov", &[]));
    out.extend_from_slice(&box_of(b"mdat", &mdat_payload()));
    out
}

/// ftyp + moov + free(64) + mdat（相邻 free 盒 → 吸收路径）。
fn mp4_with_free(free_size: u32) -> Vec<u8> {
    let mut out = box_of(b"ftyp", b"isom");
    out.extend_from_slice(&box_of(b"moov", &[]));
    out.extend_from_slice(&box_of(b"free", &vec![0u8; free_size as usize - 8]));
    out.extend_from_slice(&box_of(b"mdat", &mdat_payload()));
    out
}

fn read_tag(path: &Path) -> Option<String> {
    read_mp4_freeform_tag_file(path, MP4_ALAC_BROKEN_KEY, FREE_FORM_MEAN)
        .expect("read tag")
}

fn mdat_bytes(path: &Path) -> Vec<u8> {
    let data = fs::read(path).expect("read file");
    let top = list_top_level_boxes_file(path).expect("list boxes");
    let mdat = top.iter().find(|b| b.kind == *b"mdat").expect("mdat box");
    data[mdat.start as usize + 8..mdat.start as usize + mdat.size as usize].to_vec()
}

#[test]
fn empty_name_or_value_is_noop() {
    let path = temp_file("noop.mp4", &plain_mp4());
    let before = fs::read(&path).unwrap();
    write_mp4_freeform_tag(&path, "  ", "x", FREE_FORM_MEAN, false).unwrap();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "  ", FREE_FORM_MEAN, false).unwrap();
    assert_eq!(before, fs::read(&path).unwrap());
}

#[test]
fn missing_moov_is_an_error() {
    let path = temp_file("no-moov.mp4", &box_of(b"ftyp", b"isom"));
    let err = write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "v", FREE_FORM_MEAN, false)
        .expect_err("no moov must fail");
    assert!(err.to_string().contains("no moov box found"), "{err}");
}

#[test]
fn remux_fallback_inserts_tag_and_preserves_mdat() {
    // 无相邻 free 盒且 delta > 0 → 流式 remux。
    let path = temp_file("remux.mp4", &plain_mp4());
    let before_size = fs::metadata(&path).unwrap().len();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "tag-remux", FREE_FORM_MEAN, false)
        .unwrap();
    assert_eq!(read_tag(&path).as_deref(), Some("tag-remux"));
    assert_eq!(mdat_bytes(&path), mdat_payload());
    let after_size = fs::metadata(&path).unwrap().len();
    assert!(after_size > before_size, "remux must grow the file");
    // 顶层盒顺序与种类保持不变。
    let kinds: Vec<[u8; 4]> = list_top_level_boxes_file(&path)
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect();
    assert_eq!(kinds, vec!(*b"ftyp", *b"moov", *b"mdat"));
}

#[test]
fn adjacent_free_box_absorbs_growth() {
    // free(256) 足够大：插入标签的增量由它吸收（零偏移）。
    let path = temp_file("absorb.mp4", &mp4_with_free(256));
    let before_size = fs::metadata(&path).unwrap().len();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "tag-absorb", FREE_FORM_MEAN, false)
        .unwrap();
    assert_eq!(read_tag(&path).as_deref(), Some("tag-absorb"));
    assert_eq!(mdat_bytes(&path), mdat_payload());
    // 零偏移：文件大小不变（free 盒缩小吸收增量）。
    assert_eq!(fs::metadata(&path).unwrap().len(), before_size);
    let kinds: Vec<[u8; 4]> = list_top_level_boxes_file(&path)
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect();
    assert_eq!(kinds, vec!(*b"ftyp", *b"moov", *b"free", *b"mdat"));
}

#[test]
fn shrink_appends_free_box_and_keeps_offsets() {
    // 先写长标签（remux 增长），再换短标签 → moov 收缩 → 追加 free 盒。
    let path = temp_file("shrink.mp4", &plain_mp4());
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "long-value-0123456789", FREE_FORM_MEAN, false)
        .unwrap();
    let size_after_long = fs::metadata(&path).unwrap().len();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "s", FREE_FORM_MEAN, false).unwrap();
    assert_eq!(read_tag(&path).as_deref(), Some("s"));
    assert_eq!(mdat_bytes(&path), mdat_payload());
    // 追加的 free 盒抵消收缩：总大小回到长标签写入后的值。
    assert_eq!(fs::metadata(&path).unwrap().len(), size_after_long);
    let kinds: Vec<[u8; 4]> = list_top_level_boxes_file(&path)
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect();
    assert_eq!(kinds, vec!(*b"ftyp", *b"moov", *b"free", *b"mdat"));
}

#[test]
fn writing_same_tag_twice_is_idempotent() {
    let path = temp_file("idempotent.mp4", &mp4_with_free(128));
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "same", FREE_FORM_MEAN, false).unwrap();
    let once = fs::read(&path).unwrap();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "same", FREE_FORM_MEAN, false).unwrap();
    assert_eq!(once, fs::read(&path).unwrap());
    assert_eq!(read_tag(&path).as_deref(), Some("same"));
}

#[test]
fn replacing_value_updates_in_place() {
    let path = temp_file("replace.mp4", &mp4_with_free(256));
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "first", FREE_FORM_MEAN, false).unwrap();
    write_mp4_freeform_tag(&path, MP4_ALAC_BROKEN_KEY, "second-value", FREE_FORM_MEAN, false)
        .unwrap();
    assert_eq!(read_tag(&path).as_deref(), Some("second-value"));
    assert_eq!(mdat_bytes(&path), mdat_payload());
}