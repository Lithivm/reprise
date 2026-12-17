use std::fs;
use std::path::PathBuf;

use reprise_crypto::defrag::{defragment_bytes, defragment_file, FASTSTART_FREE_PADDING_BYTES};
use reprise_crypto::media::iter_boxes;
use reprise_crypto::mp4::TrackMetadata;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("defrag")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures_dir().join(name)).unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn meta() -> TrackMetadata {
    let mut md = TrackMetadata::default();
    md.title = "Song".into();
    md.artist = "Artist".into();
    md.album = "Album".into();
    md
}

const CASES: [&str; 5] = ["simple", "alac", "video_desc", "edts", "multitrack"];

#[test]
fn defragment_bytes_matches_hiro_all_variants() {
    let md = meta();
    for name in CASES {
        let input = fixture(&format!("{name}_in.bin"));
        let out = defragment_bytes(&input, None, true, FASTSTART_FREE_PADDING_BYTES)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(out, fixture(&format!("{name}_out.bin")), "case {name} default");

        let out_meta = defragment_bytes(&input, Some(&md), true, FASTSTART_FREE_PADDING_BYTES)
            .unwrap_or_else(|e| panic!("{name} meta: {e}"));
        assert_eq!(
            out_meta,
            fixture(&format!("{name}_meta_out.bin")),
            "case {name} meta"
        );

        let out_nofast = defragment_bytes(&input, None, false, FASTSTART_FREE_PADDING_BYTES)
            .unwrap_or_else(|e| panic!("{name} nofast: {e}"));
        assert_eq!(
            out_nofast,
            fixture(&format!("{name}_nofast_out.bin")),
            "case {name} nofast"
        );

        let out_nopad = defragment_bytes(&input, None, true, 0)
            .unwrap_or_else(|e| panic!("{name} nopad: {e}"));
        assert_eq!(
            out_nopad,
            fixture(&format!("{name}_nopad_out.bin")),
            "case {name} nopad"
        );
    }
}

#[test]
fn progressive_structure_and_payload() {
    let input = fixture("simple_in.bin");
    let out = defragment_bytes(&input, None, true, FASTSTART_FREE_PADDING_BYTES).unwrap();
    let top: Vec<[u8; 4]> = iter_boxes(&out, 0, out.len())
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect();
    assert_eq!(top, vec![*b"ftyp", *b"moov", *b"free", *b"mdat"]);
    let boxes = iter_boxes(&out, 0, out.len()).unwrap();
    let free = boxes.iter().find(|b| b.kind == *b"free").unwrap();
    assert_eq!(free.size, FASTSTART_FREE_PADDING_BYTES);
    let ftyp = &out[boxes[0].payload_start()..boxes[0].end()];
    assert_eq!(ftyp, b"M4A \0\0\0\0M4A isomiso2");
    let mdat = boxes.iter().find(|b| b.kind == *b"mdat").unwrap();
    let payload = &out[mdat.payload_start()..mdat.end()];
    assert_eq!(
        payload,
        [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].as_slice()
    );

    let out_meta = defragment_bytes(&input, Some(&meta()), true, FASTSTART_FREE_PADDING_BYTES).unwrap();
    let top_meta: Vec<[u8; 4]> = iter_boxes(&out_meta, 0, out_meta.len())
        .unwrap()
        .iter()
        .map(|b| b.kind)
        .collect();
    assert_eq!(top_meta, vec![*b"ftyp", *b"moov", *b"mdat"]);
}

#[test]
fn defragment_file_round_trip_and_overwrite_guard() {
    let input = fixture("simple_in.bin");
    let expected = fixture("simple_out.bin");
    let dir = std::env::temp_dir().join(format!("reprise-defrag-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("frag.mp4");
    let dst = dir.join("prog.mp4");
    fs::write(&src, &input).unwrap();
    let count = defragment_file(&src, &dst, false, None, true, FASTSTART_FREE_PADDING_BYTES, true).unwrap();
    assert_eq!(count, 3);
    assert_eq!(fs::read(&dst).unwrap(), expected);
    assert!(defragment_file(&src, &dst, false, None, true, FASTSTART_FREE_PADDING_BYTES, true).is_err());
    let count = defragment_file(&src, &dst, true, Some(&meta()), true, FASTSTART_FREE_PADDING_BYTES, true).unwrap();
    assert_eq!(count, 3);
    assert_eq!(fs::read(&dst).unwrap(), fixture("simple_meta_out.bin"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_invalid_fragmented_input() {
    assert!(defragment_bytes(b"", None, true, 0).is_err());
    assert!(defragment_bytes(b"\0\0\0\x08ftyp", None, true, 0).is_err());
    let input = fixture("simple_in.bin");
    assert!(defragment_bytes(&input[..input.len() - 4], None, true, 0).is_err());
}
