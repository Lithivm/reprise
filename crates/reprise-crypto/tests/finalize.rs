use std::fs;
use std::path::PathBuf;

use reprise_crypto::mp4::TrackMetadata;
use reprise_crypto::pipeline::{
    defragment_in_place, finalize_m4a_file, list_top_level_boxes_file, TopLevelBox,
    MAX_MOOV_BYTES,
};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("finalize")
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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-finalize-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn assert_no_parts(dir: &std::path::Path) {
    let leftovers: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "leftover part files: {leftovers:?}");
}

#[test]
fn finalize_matches_hiro_fixtures() {
    let cases = [
        ("frag_progressive", false, true, true),
        ("frag_progressive_meta", true, true, true),
        ("frag_progressive_nofast", false, false, true),
        ("nonfast_faststart", false, true, false),
        ("nonfast_faststart_meta", true, true, false),
        ("faststart_meta", true, true, false),
        ("noop_fast", false, true, false),
        ("noop_nofast", false, false, false),
        ("moof_mfra", true, true, false),
    ];
    let md = meta();
    for (name, use_meta, faststart, progressive) in cases {
        let dir = temp_dir(name);
        let input = fixture(&format!("{name}_in.bin"));
        let expected = fixture(&format!("{name}_out.bin"));
        let path = dir.join("track.m4a");
        fs::write(&path, &input).unwrap();
        let metadata = if use_meta { Some(&md) } else { None };
        finalize_m4a_file(&path, metadata, faststart, progressive, true)
            .unwrap_or_else(|e| panic!("case {name}: {e}"));
        assert_eq!(fs::read(&path).unwrap(), expected, "case {name}");
        assert_no_parts(&dir);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn list_top_level_boxes_matches_file_layout() {
    let dir = temp_dir("list");
    let path = dir.join("in.bin");
    fs::write(&path, fixture("faststart_meta_in.bin")).unwrap();
    let boxes = list_top_level_boxes_file(&path).unwrap();
    let top: Vec<[u8; 4]> = boxes.iter().map(|b| b.kind).collect();
    assert_eq!(top, vec![*b"ftyp", *b"moov", *b"free", *b"mdat"]);
    assert_eq!(
        boxes.iter().map(|b| (b.start, b.size)).collect::<Vec<_>>(),
        vec![(0, 28), (28, 456), (484, 16384), (16868, 19)]
    );
    assert_eq!(boxes[1], TopLevelBox { kind: *b"moov", start: 28, size: 456 });
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn defragment_in_place_handles_fragmented_and_plain_files() {
    let dir = temp_dir("inplace");
    let path = dir.join("frag.m4a");
    fs::write(&path, fixture("frag_progressive_meta_in.bin")).unwrap();
    assert!(defragment_in_place(&path, Some(&meta()), true, true).unwrap());
    assert_eq!(fs::read(&path).unwrap(), fixture("frag_progressive_meta_out.bin"));
    assert_no_parts(&dir);

    let plain = dir.join("plain.m4a");
    let plain_bytes = fixture("noop_fast_in.bin");
    fs::write(&plain, &plain_bytes).unwrap();
    assert!(!defragment_in_place(&plain, None, true, true).unwrap());
    assert_eq!(fs::read(&plain).unwrap(), plain_bytes);
    assert_no_parts(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_moov_larger_than_limit() {
    let dir = temp_dir("big");
    let path = dir.join("big.m4a");
    let size = MAX_MOOV_BYTES + 8;
    let mut file = fs::File::create(&path).unwrap();
    use std::io::Write;
    file.write_all(&(size as u32).to_be_bytes()).unwrap();
    file.write_all(b"moov").unwrap();
    file.flush().unwrap();
    file.set_len(size).unwrap();
    drop(file);
    let err = finalize_m4a_file(&path, Some(&meta()), true, false, false).unwrap_err();
    assert!(err.to_string().contains("moov box is too large"), "{err}");
    assert_no_parts(&dir);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rejects_truncated_and_malformed_boxes() {
    let dir = temp_dir("bad");
    let extended = dir.join("extended.bin");
    // size == 1 declares a 64-bit size but the extended header is missing.
    fs::write(&extended, [0, 0, 0, 1, b'm', b'o', b'o', b'v']).unwrap();
    let err = list_top_level_boxes_file(&extended).unwrap_err();
    assert!(err.to_string().contains("truncated extended box header"), "{err}");

    let malformed = dir.join("malformed.bin");
    // size 4 is smaller than the 8-byte box header.
    fs::write(&malformed, [0, 0, 0, 4, b'f', b'r', b'e', b'e']).unwrap();
    let err = list_top_level_boxes_file(&malformed).unwrap_err();
    assert!(err.to_string().contains("malformed box"), "{err}");

    // Truncating a real file's last box should be reported by the same check.
    let truncated = dir.join("truncated.bin");
    let mut data = fixture("faststart_meta_in.bin");
    data.truncate(data.len() - 5);
    fs::write(&truncated, &data).unwrap();
    let err = list_top_level_boxes_file(&truncated).unwrap_err();
    assert!(err.to_string().contains("malformed box"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}
