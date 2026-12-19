//! Freeform tag upsert/read tests mirroring hiro's
//! `test_alac_broken_freeform_tag_and_in_place_moov_upsert` (AGPL-3.0 reference).

use std::fs;
use std::path::PathBuf;

use reprise_crypto::media::iter_boxes;
use reprise_crypto::mp4::{
    build_ilst_box, list_top_level_boxes_bytes, read_moov_freeform_tag,
    read_mp4_freeform_tag_bytes, read_mp4_freeform_tag_file, upsert_moov_freeform_tag,
    upsert_moov_metadata, MP4_ALAC_BROKEN_KEY, TrackMetadata,
};

const FREE_FORM_MEAN: &str = "com.apple.iTunes";

fn pack(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&(8u32 + payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn children(blob: &[u8], start: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    iter_boxes(blob, start, end)
        .unwrap()
        .into_iter()
        .map(|b| (b.kind, b.start, b.end()))
        .collect()
}

fn first_child(blob: &[u8], start: usize, end: usize, kind: &[u8; 4]) -> (usize, usize) {
    children(blob, start, end)
        .into_iter()
        .find(|(k, _, _)| *k == *kind)
        .map(|(_, s, e)| (s, e))
        .unwrap_or_else(|| panic!("no {} box", String::from_utf8_lossy(kind)))
}

/// Parse one `----` payload into (mean, name, values).
fn freeform(payload: &[u8]) -> (String, String, Vec<String>) {
    let (mut mean, mut name, mut values) = (String::new(), String::new(), Vec::new());
    let mut offset = 0usize;
    while offset + 8 <= payload.len() {
        let size = u32::from_be_bytes(payload[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = &payload[offset + 4..offset + 8];
        let body = &payload[offset + 8..offset + size];
        match kind {
            k if k == b"mean" => mean = String::from_utf8_lossy(&body[4..]).into_owned(),
            k if k == b"name" => name = String::from_utf8_lossy(&body[4..]).into_owned(),
            k if k == b"data" => values.push(String::from_utf8_lossy(&body[8..]).into_owned()),
            _ => {}
        }
        offset += size;
    }
    (mean, name, values)
}

/// `box_span` is the full box of a container (e.g. `ilst`); return its `----` children.
fn container_freeforms(blob: &[u8], box_span: (usize, usize)) -> Vec<(String, String, Vec<String>)> {
    let (start, end) = box_span;
    let container = iter_boxes(blob, start, end)
        .unwrap()
        .into_iter()
        .next()
        .expect("container box");
    children(blob, container.payload_start(), container.end())
        .into_iter()
        .filter(|(kind, _, _)| *kind == *b"----")
        .map(|(_, s, e)| freeform(&blob[s + 8..e]))
        .collect()
}

#[test]
fn alac_broken_freeform_only_when_set() {
    let clean = build_ilst_box(&TrackMetadata {
        title: "Clean".into(),
        ..TrackMetadata::default()
    })
    .unwrap();
    assert!(container_freeforms(&clean, (0, clean.len()))
        .iter()
        .all(|(_, name, _)| name != MP4_ALAC_BROKEN_KEY));

    let mut damaged = TrackMetadata::default();
    damaged.title = "Damaged".into();
    damaged.alac_broken = "result=damaged".into();
    let ilst = build_ilst_box(&damaged).unwrap();
    assert!(container_freeforms(&ilst, (0, ilst.len()))
        .iter()
        .any(|(mean, name, values)| mean == FREE_FORM_MEAN
            && name == MP4_ALAC_BROKEN_KEY
            && values == &["result=damaged".to_string()]));
}

#[test]
fn moov_upsert_preserves_length_and_tags() {
    let tag_val = "result=damaged; noEnd=1; hidden=0; oversize=0; bad=#0@0.000:noEnd; endTagRepair=on; conceal=on; by=hiro";
    let swre = pack(b"swre", b"\x00\x00\x00\x00\x55\xc4Apple Packager 1.0\x00");
    let moov = pack(b"moov", &pack(b"udta", &swre));
    let mut meta_src = TrackMetadata::default();
    meta_src.title = "Keep Title".into();
    meta_src.artist = "Keep Artist".into();
    meta_src.isrc = "USRC17607839".into();
    let moov = upsert_moov_metadata(&moov, &meta_src, 4096).unwrap();

    // Inject an uppercase twin first, then replace with the canonical key.
    let moov_with_upper =
        upsert_moov_freeform_tag(&moov, "ALACBROKEN", "old-upper", FREE_FORM_MEAN).unwrap();
    assert_eq!(moov_with_upper.len(), moov.len());
    let updated = upsert_moov_freeform_tag(
        &moov_with_upper,
        MP4_ALAC_BROKEN_KEY,
        tag_val,
        FREE_FORM_MEAN,
    )
    .unwrap();
    assert_eq!(updated.len(), moov.len());
    assert_eq!(
        read_moov_freeform_tag(&updated, MP4_ALAC_BROKEN_KEY, FREE_FORM_MEAN)
            .unwrap()
            .as_deref(),
        Some(tag_val)
    );
    assert_eq!(
        read_moov_freeform_tag(&updated, "ISRC", FREE_FORM_MEAN)
            .unwrap()
            .as_deref(),
        Some("USRC17607839")
    );
    // swre preserved and no duplicate AlacBroken/ALACBROKEN twins remain.
    assert!(updated.windows(18).any(|w| w == b"Apple Packager 1.0"));
    let (_, udta_start, udta_end) = children(&updated, 8, updated.len())
        .into_iter()
        .find(|(k, _, _)| *k == *b"udta")
        .unwrap();
    let (meta_start, meta_end) = first_child(&updated, udta_start + 8, udta_end, b"meta");
    // meta payload = version(4) + hdlr + ilst + free padding.
    let ilst_span = first_child(&updated, meta_start + 12, meta_end, b"ilst");
    let broken: Vec<_> = container_freeforms(&updated, ilst_span)
        .into_iter()
        .filter(|(_, name, _)| name.to_lowercase() == "alacbroken")
        .collect();
    assert_eq!(
        broken,
        vec![(
            FREE_FORM_MEAN.to_owned(),
            "AlacBroken".to_owned(),
            vec![tag_val.to_owned()]
        )]
    );
}

#[test]
fn multi_udta_updates_meta_bearing_udta_only() {
    let tag_val = "result=damaged; by=hiro";
    let swre = pack(b"swre", b"\x00\x00\x00\x00\x55\xc4Apple Packager 1.0\x00");
    // Second udta carries meta(hdlr + ilst(AlacBroken=old)), mirroring hiro's
    // `upsert_moov_metadata(empty_moov, ...)[16:]` construction.
    let mut old = TrackMetadata::default();
    old.title = "Keep".into();
    old.alac_broken = "old".into();
    let inner_moov = upsert_moov_metadata(&pack(b"moov", &[]), &old, 0).unwrap();
    let second_udta_body = inner_moov[16..].to_vec();
    let mut moov_body = pack(b"udta", &swre);
    moov_body.extend_from_slice(&pack(b"udta", &second_udta_body));
    let multi_udta = pack(b"moov", &moov_body);
    let multi_updated =
        upsert_moov_freeform_tag(&multi_udta, MP4_ALAC_BROKEN_KEY, tag_val, FREE_FORM_MEAN).unwrap();
    assert_eq!(
        read_moov_freeform_tag(&multi_updated, MP4_ALAC_BROKEN_KEY, FREE_FORM_MEAN)
            .unwrap()
            .as_deref(),
        Some(tag_val)
    );
    assert_eq!(
        multi_updated.windows(10).filter(|w| w == b"AlacBroken").count(),
        1
    );
    assert!(multi_updated.windows(18).any(|w| w == b"Apple Packager 1.0"));
}

#[test]
fn malformed_meta_raises_instead_of_dropping_tags() {
    let swre = pack(b"swre", b"\x00\x00\x00\x00\x55\xc4Apple Packager 1.0\x00");
    let bad_meta = pack(b"meta", b"\x00\x00\x00\x00\xde\xad\xbe\xef");
    let mut udta_body = bad_meta;
    udta_body.extend_from_slice(&swre);
    let moov = pack(b"moov", &pack(b"udta", &udta_body));
    assert!(upsert_moov_freeform_tag(&moov, MP4_ALAC_BROKEN_KEY, "v", FREE_FORM_MEAN).is_err());
}

#[test]
fn empty_name_or_value_is_noop() {
    let mut meta_src = TrackMetadata::default();
    meta_src.title = "X".into();
    let moov = upsert_moov_metadata(&pack(b"moov", &pack(b"udta", &[])), &meta_src, 0).unwrap();
    assert_eq!(
        upsert_moov_freeform_tag(&moov, "  ", "v", FREE_FORM_MEAN).unwrap(),
        moov
    );
    assert_eq!(
        upsert_moov_freeform_tag(&moov, "KEY", "  ", FREE_FORM_MEAN).unwrap(),
        moov
    );
}

#[test]
fn list_top_level_boxes_and_file_read() {
    let mut meta_src = TrackMetadata::default();
    meta_src.title = "FileTag".into();
    let moov = upsert_moov_metadata(&pack(b"moov", &[]), &meta_src, 0).unwrap();
    let mut blob = pack(b"ftyp", b"isom");
    blob.extend_from_slice(&moov);
    blob.extend_from_slice(&pack(b"mdat", &[7u8; 32]));
    let boxes = list_top_level_boxes_bytes(&blob).unwrap();
    let kinds: Vec<[u8; 4]> = boxes.iter().map(|b| b.kind).collect();
    assert_eq!(kinds, vec![*b"ftyp", *b"moov", *b"mdat"]);
    assert_eq!(boxes[1].size, moov.len());

    let dir = std::env::temp_dir().join(format!("reprise-freeform-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join("tagged.m4a");
    fs::write(&path, &blob).unwrap();
    assert_eq!(read_mp4_freeform_tag_file(&path, "HIROTEST", FREE_FORM_MEAN).unwrap(), None);
    let tagged = upsert_moov_freeform_tag(&moov, "HIROTEST", "value-1", FREE_FORM_MEAN).unwrap();
    let mut blob2 = pack(b"ftyp", b"isom");
    blob2.extend_from_slice(&tagged);
    fs::write(&path, &blob2).unwrap();
    assert_eq!(
        read_mp4_freeform_tag_file(&path, "HIROTEST", FREE_FORM_MEAN)
            .unwrap()
            .as_deref(),
        Some("value-1")
    );
    assert_eq!(
        read_mp4_freeform_tag_bytes(&blob2, "hirotest", FREE_FORM_MEAN)
            .unwrap()
            .as_deref(),
        Some("value-1") // case-insensitive fallback
    );
    let _ = fs::remove_dir_all(&dir);
}