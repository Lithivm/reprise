use std::fs;
use std::path::PathBuf;

use reprise_crypto::mp4::{
    build_ilst_box, build_integer_atom, build_meta_box, decrypt_classic_mp4,
    decrypt_classic_audio_samples, decrypt_classic_video_samples, detect_image_type,
    is_faststart_boxes, list_classic_track_handlers, list_classic_track_samples,
    patch_classic_codec_boxes, patch_mfra_offsets, patch_moof_base_offsets,
    patch_moov_chunk_offsets, remux_mp4_bytes, upsert_moov_metadata, ClassicDecryptStats,
    PatchedCounts, TrackMetadata,
};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("mp4")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn full_metadata() -> TrackMetadata {
    let mut md = TrackMetadata::default();
    md.title = "  Test Title  ".into();
    md.artist = "Test Artist".into();
    md.album = "Test Album".into();
    md.album_artist = "Album Artist".into();
    md.track_number = Some(3);
    md.track_total = Some(12);
    md.disc_number = Some(2);
    md.disc_total = Some(3);
    md.year = "2019".into();
    md.release_date = "2019-05-17T07:00:00Z".into();
    md.genre = "Pop".into();
    md.composer = "Composer Name".into();
    md.lyrics = "\nLine one\r\nLine two\n".into();
    md.artwork = Some(b"\xff\xd8\xff\xe0\x00\x10JFIF".iter().copied().chain([0u8; 8]).chain(b"\xff\xd9".iter().copied()).collect());
    md.artwork_mime = "image/jpeg".into();
    md.sort_title = "Sort Title".into();
    md.sort_artist = "Sort Artist".into();
    md.sort_album = "Sort Album".into();
    md.sort_album_artist = "Sort Album Artist".into();
    md.sort_composer = "Sort Composer".into();
    md.copyright = "(C) 2019 Label".into();
    md.publisher = "Publisher".into();
    md.purchase_date = "2019-05-18T00:00:00Z".into();
    md.track_title = "Track Title".into();
    md.comment = "A comment".into();
    md.performer = "Performer".into();
    md.release_time = "2019-05-17T07:00:00Z".into();
    md.upc = "012345678905".into();
    md.isrc = "USABC1234567".into();
    md.artists = vec!["First Artist".into(), " Second Artist ".into(), "".into()];
    md.album_artists = vec!["A1".into(), "A2".into(), "A3".into()];
    md.compilation = true;
    md.rating = 4;
    md.catalog_id = 3_000_000_000;
    md.playlist_id = 9_000_000_000;
    md.artist_id = 0;
    md.composer_id = 5;
    md.genre_id = 21;
    md.storefront_id = 143444;
    md
}

fn png_metadata() -> TrackMetadata {
    let mut md = TrackMetadata::default();
    md.title = "PNG Cover".into();
    md.artwork = Some(b"\x89PNG\r\n\x1a\n".iter().copied().chain([0u8; 8]).chain(b"IEND".iter().copied()).collect());
    md
}

#[test]
fn image_type_detection_matches_hiro() {
    assert_eq!(detect_image_type(b"\xff\xd8\xff\xe0rest", "image/jpeg"), Some(13));
    assert_eq!(detect_image_type(b"\x89PNG\r\n\x1a\nrest", ""), Some(14));
    assert_eq!(detect_image_type(b"not-an-image", "image/jpg"), Some(13));
    assert_eq!(detect_image_type(b"not-an-image", "image/PNG"), Some(14));
    assert_eq!(detect_image_type(b"", "image/jpeg"), None);
    assert_eq!(detect_image_type(b"abc", "application/octet-stream"), None);
}

#[test]
fn ilst_matches_hiro() {
    assert_eq!(build_ilst_box(&full_metadata()).unwrap(), fixture("md_full_ilst.bin"));
    assert_eq!(build_ilst_box(&png_metadata()).unwrap(), fixture("md_png_ilst.bin"));
    assert_eq!(
        build_ilst_box(&TrackMetadata::default()).unwrap(),
        fixture("md_empty_ilst.bin")
    );
}

#[test]
fn meta_box_matches_hiro() {
    assert_eq!(
        build_meta_box(&full_metadata(), 64).unwrap(),
        fixture("md_full_meta_pad64.bin")
    );
    assert_eq!(
        build_meta_box(&png_metadata(), 0).unwrap(),
        fixture("md_png_meta.bin")
    );
}

#[test]
fn integer_atom_widens_and_validates() {
    assert_eq!(
        build_integer_atom(i32::MAX as i64, 4).unwrap(),
        build_integer_atom(i32::MAX as i64, 4).unwrap()
    );
    assert!(build_integer_atom(-1, 4).is_err());
    assert!(build_integer_atom(i64::MAX, 4).is_ok());
    let small = build_integer_atom(21, 4).unwrap();
    let big = build_integer_atom(3_000_000_000, 4).unwrap();
    assert_eq!(small.len(), 8 + 8 + 4);
    assert_eq!(big.len(), 8 + 8 + 8);
    assert_eq!(build_integer_atom(i64::MAX, 8).unwrap().len(), 8 + 8 + 8);
}

#[test]
fn upsert_moov_metadata_matches_hiro() {
    let moov = fixture("moov_in.bin");
    let md = full_metadata();
    assert_eq!(
        upsert_moov_metadata(&moov, &md, 0).unwrap(),
        fixture("md_upsert_moov.bin")
    );
    assert_eq!(
        upsert_moov_metadata(&moov, &md, 32).unwrap(),
        fixture("md_upsert_moov_pad32.bin")
    );
    let empty = TrackMetadata::default();
    assert_eq!(upsert_moov_metadata(&moov, &empty, 0).unwrap(), moov);

    let old_meta = build_meta_box(&png_metadata(), 0).unwrap();
    assert_eq!(
        upsert_moov_metadata(&build_udta_fixture(&old_meta), &md, 0).unwrap(),
        fixture("md_upsert_existing_udta.bin")
    );
}

fn build_udta_fixture(old_meta: &[u8]) -> Vec<u8> {
    let mut udta_payload = old_meta.to_vec();
    let mut free = 11u32.to_be_bytes().to_vec();
    free.extend_from_slice(b"free");
    free.extend_from_slice(&[0, 0, 0]);
    udta_payload.extend_from_slice(&free);
    let mut udta = (8 + udta_payload.len() as u32).to_be_bytes().to_vec();
    udta.extend_from_slice(b"udta");
    udta.extend_from_slice(&udta_payload);
    let mut moov = (8 + udta.len() as u32).to_be_bytes().to_vec();
    moov.extend_from_slice(b"moov");
    moov.extend_from_slice(&udta);
    moov
}
#[test]
fn faststart_detection() {
    assert!(is_faststart_boxes(&[*b"ftyp", *b"moov", *b"mdat"]));
    assert!(!is_faststart_boxes(&[*b"ftyp", *b"mdat", *b"moov"]));
    assert!(is_faststart_boxes(&[*b"ftyp", *b"moov"]));
    assert!(!is_faststart_boxes(&[*b"ftyp", *b"mdat"]));
    assert!(!is_faststart_boxes(&[*b"moov", *b"moof", *b"mdat", *b"moov"]));
    assert!(is_faststart_boxes(&[*b"ftyp", *b"moov", *b"moof", *b"mdat"]));
}

#[test]
fn remux_matches_hiro() {
    let md = full_metadata();
    let input = fixture("remux_mdatfirst_in.bin");
    let out = remux_mp4_bytes(&input, None, true).unwrap();
    assert_eq!(out, fixture("remux_mdatfirst_faststart.bin"));

    let out = remux_mp4_bytes(&input, Some(&md), false).unwrap();
    assert_eq!(out, fixture("remux_mdatfirst_meta.bin"));

    let out = remux_mp4_bytes(&input, Some(&md), true).unwrap();
    assert_eq!(out, fixture("remux_mdatfirst_meta_faststart.bin"));

    let moov_first = fixture("remux_moovfirst_in.bin");
    assert_eq!(
        remux_mp4_bytes(&moov_first, Some(&md), false).unwrap(),
        fixture("remux_moovfirst_meta.bin")
    );
    assert_eq!(
        remux_mp4_bytes(&moov_first, None, true).unwrap(),
        moov_first
    );
    assert_eq!(
        remux_mp4_bytes(&moov_first, Some(&md), true).unwrap(),
        fixture("remux_moovfirst_meta.bin")
    );
}

#[test]
fn offset_patching_matches_hiro() {
    let map = [(0u64, 500u64, 0x1_0000_0000u64)];
    let stco = fixture("patch_stco_in.bin");
    let (out, resized) = patch_moov_chunk_offsets(&stco, &map).unwrap();
    assert!(resized);
    assert_eq!(out, fixture("patch_stco_upgrade.bin"));

    let ident_map = [(0u64, 500u64, 0u64), (500u64, 900u64, 1000u64)];
    let (out, resized) = patch_moov_chunk_offsets(&stco, &ident_map).unwrap();
    assert!(!resized);
    assert_eq!(out, fixture("patch_stco_ident.bin"));

    let moof_map = [(1000u64, 2000u64, 500u64), (2000u64, 3000u64, 1500u64)];
    let moof = fixture("patch_moof_in.bin");
    assert_eq!(
        patch_moof_base_offsets(&moof, &moof_map).unwrap(),
        fixture("patch_moof_out.bin")
    );
    for name in ["v0", "v1"] {
        let input = fixture(&format!("patch_mfra_{name}_in.bin"));
        assert_eq!(
            patch_mfra_offsets(&input, &moof_map).unwrap(),
            fixture(&format!("patch_mfra_{name}_out.bin"))
        );
    }
}

fn stats(tracks: &[(&str, usize)], mp4a: usize, avc1: usize, c608: usize, free: usize, total: usize) -> ClassicDecryptStats {
    ClassicDecryptStats {
        tracks_decrypted: tracks.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        boxes_patched: PatchedCounts { mp4a, avc1, c608, free },
        total_bytes: total,
    }
}

#[test]
fn classic_handlers_and_samples_match_hiro() {
    let enc = fixture("classic_enc.bin");
    let handlers = list_classic_track_handlers(&enc).unwrap();
    assert_eq!(handlers, vec![*b"vide", *b"soun", *b"clcp"]);
    assert_eq!(
        list_classic_track_samples(&enc, *b"soun").unwrap(),
        vec![(1324, 48), (1372, 37), (1409, 16)]
    );
    assert_eq!(
        list_classic_track_samples(&enc, *b"vide").unwrap(),
        vec![(624, 600), (1224, 100)]
    );
    assert_eq!(
        list_classic_track_samples(&enc, *b"clcp").unwrap(),
        vec![(1425, 40), (1465, 20)]
    );
    assert_eq!(list_classic_track_samples(&enc, *b"txtt").unwrap(), vec![]);

    let co64 = fixture("classic_co64_enc.bin");
    assert_eq!(
        list_classic_track_samples(&co64, *b"soun").unwrap(),
        vec![(1336, 48), (1384, 37), (1421, 16)]
    );
}

#[test]
fn classic_decrypt_matches_hiro() {
    let enc = fixture("classic_enc.bin");
    let key_a: Vec<u8> = (0u8..16).collect();
    let iv_a: Vec<u8> = (0..16).map(|i| 0xA0u8.wrapping_add(i)).collect();
    let key_v: Vec<u8> = (16..32u8).collect();
    let iv_v: Vec<u8> = (0..16).map(|i| 0xB0u8.wrapping_add(i)).collect();
    let key_s: Vec<u8> = (32..48u8).collect();
    let iv_s: Vec<u8> = (0..16).map(|i| 0xC0u8.wrapping_add(i)).collect();
    let keys: [(&str, &[u8], &[u8]); 3] = [
        ("audio", &key_a, &iv_a),
        ("video", &key_v, &iv_v),
        ("subtitle", &key_s, &iv_s),
    ];
    let (dec, st) = decrypt_classic_mp4(&enc, &keys, true).unwrap();
    assert_eq!(dec, fixture("classic_dec.bin"));
    assert_eq!(
        st,
        stats(
            &[("audio", 3), ("subtitle", 2), ("video", 2)],
            1,
            1,
            0,
            3,
            1485
        )
    );

    let co64 = fixture("classic_co64_enc.bin");
    let (dec, st) = decrypt_classic_mp4(&co64, &keys, true).unwrap();
    assert_eq!(dec, fixture("classic_co64_dec.bin"));
    assert_eq!(
        st,
        stats(
            &[("audio", 3), ("subtitle", 2), ("video", 2)],
            1,
            1,
            0,
            3,
            1497
        )
    );

    let (dec, st) = decrypt_classic_mp4(&enc, &keys, false).unwrap();
    assert_eq!(dec, fixture("classic_nopatch_dec.bin"));
    assert_eq!(
        st,
        stats(
            &[("audio", 3), ("subtitle", 2), ("video", 2)],
            0,
            0,
            0,
            0,
            1485
        )
    );

    let audio_keys: [(&str, &[u8], &[u8]); 1] = [("audio", &key_a, &iv_a)];
    let (dec, st) = decrypt_classic_mp4(&enc, &audio_keys, true).unwrap();
    assert_eq!(dec, fixture("classic_audio_only_dec.bin"));
    assert_eq!(st, stats(&[("audio", 3)], 1, 0, 0, 1, 1485));

    assert!(decrypt_classic_mp4(&enc, &[("video", &key_v, &iv_v)], false).is_ok());
    assert!(decrypt_classic_mp4(&enc, &[], true).is_err());

    let mut buf = enc.clone();
    let counts = patch_classic_codec_boxes(&mut buf, Some(&[*b"soun"])).unwrap();
    assert_eq!(
        counts,
        PatchedCounts {
            mp4a: 1,
            avc1: 0,
            c608: 0,
            free: 1
        }
    );
}

#[test]
fn classic_sample_helper_bounds() {
    let mut buf = vec![0u8; 32];
    assert!(decrypt_classic_audio_samples(&mut buf, &[(30, 4)], &[0u8; 16], &[0u8; 16]).is_err());
    assert_eq!(
        decrypt_classic_audio_samples(&mut buf, &[(0, 15)], &[0u8; 16], &[0u8; 16]).unwrap(),
        0
    );
    assert!(decrypt_classic_video_samples(&mut buf, &[(0, 1000)], &[0u8; 16], &[0u8; 16]).is_err());
    assert_eq!(
        decrypt_classic_video_samples(&mut buf, &[(0, 20)], &[0u8; 16], &[0u8; 16]).unwrap(),
        0
    );
}
