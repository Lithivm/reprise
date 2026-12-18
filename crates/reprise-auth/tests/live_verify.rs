use std::path::PathBuf;

use reprise_auth::live::{
    extract_dispatch_verification_meta, inspect_mp4_artifact, verify_chunk_hashes,
    verify_downloaded_artifact, ChunksInfo, VerificationParams,
};
use serde_json::{json, Value};

fn build_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

#[allow(clippy::too_many_arguments)]
fn build_fmp4_sample(
    timescale: u32,
    sample_rate_16: u32,
    alac_sample_rate: Option<u32>,
    sample_durations: &[u32],
    mvhd_duration: u32,
    codec: &[u8; 4],
) -> Vec<u8> {
    let mut ftyp_payload = b"iso6".to_vec();
    ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"iso6mp41");
    let ftyp = build_box(b"ftyp", &ftyp_payload);

    let mut mvhd_payload = Vec::new();
    for value in [0u32, 0, 0, timescale, mvhd_duration] {
        mvhd_payload.extend_from_slice(&value.to_be_bytes());
    }
    mvhd_payload.extend_from_slice(&[0u8; 88]);
    let mvhd = build_box(b"mvhd", &mvhd_payload);

    let mut tkhd_payload = Vec::new();
    for value in [0u32, 0, 0, 1] {
        tkhd_payload.extend_from_slice(&value.to_be_bytes());
    }
    tkhd_payload.extend_from_slice(&[0u8; 76]);
    let tkhd = build_box(b"tkhd", &tkhd_payload);

    let mut mdhd_payload = Vec::new();
    for value in [0u32, 0, 0, timescale, 0] {
        mdhd_payload.extend_from_slice(&value.to_be_bytes());
    }
    mdhd_payload.extend_from_slice(&[0u8; 4]);
    let mdhd = build_box(b"mdhd", &mdhd_payload);

    let mut hdlr_payload = vec![0u8; 8];
    hdlr_payload.extend_from_slice(b"soun");
    hdlr_payload.extend_from_slice(&[0u8; 12]);
    hdlr_payload.extend_from_slice(b"Sound\0");
    let hdlr = build_box(b"hdlr", &hdlr_payload);

    let mut ase_prefix = vec![0u8; 24];
    ase_prefix.extend_from_slice(&((sample_rate_16 & 0xFFFF) << 16).to_be_bytes());
    let mut nested = Vec::new();
    if let Some(alac_rate) = alac_sample_rate {
        let mut alac_cfg = vec![0u8; 24];
        alac_cfg.extend_from_slice(&alac_rate.to_be_bytes());
        nested = build_box(b"alac", &alac_cfg);
    }
    let mut sample_entry_payload = ase_prefix;
    sample_entry_payload.extend_from_slice(&nested);
    let sample_entry = build_box(codec, &sample_entry_payload);
    let mut stsd_payload = Vec::new();
    stsd_payload.extend_from_slice(&0u32.to_be_bytes());
    stsd_payload.extend_from_slice(&1u32.to_be_bytes());
    stsd_payload.extend_from_slice(&sample_entry);
    let stsd = build_box(b"stsd", &stsd_payload);
    let stbl = build_box(b"stbl", &stsd);
    let minf = build_box(b"minf", &stbl);
    let mut mdia_payload = mdhd;
    mdia_payload.extend_from_slice(&hdlr);
    mdia_payload.extend_from_slice(&minf);
    let mdia = build_box(b"mdia", &mdia_payload);
    let mut trak_payload = tkhd;
    trak_payload.extend_from_slice(&mdia);
    let trak = build_box(b"trak", &trak_payload);
    let mut moov_payload = mvhd;
    moov_payload.extend_from_slice(&trak);
    let moov = build_box(b"moov", &moov_payload);

    let mut tfhd_payload = Vec::new();
    tfhd_payload.extend_from_slice(&0u32.to_be_bytes());
    tfhd_payload.extend_from_slice(&1u32.to_be_bytes());
    let tfhd = build_box(b"tfhd", &tfhd_payload);
    let mut trun_payload = Vec::new();
    trun_payload.extend_from_slice(&0x0000_0300u32.to_be_bytes());
    trun_payload.extend_from_slice(&(sample_durations.len() as u32).to_be_bytes());
    for duration in sample_durations {
        trun_payload.extend_from_slice(&duration.to_be_bytes());
        trun_payload.extend_from_slice(&16u32.to_be_bytes());
    }
    let trun = build_box(b"trun", &trun_payload);
    let mut traf_payload = tfhd;
    traf_payload.extend_from_slice(&trun);
    let traf = build_box(b"traf", &traf_payload);
    let moof = build_box(b"moof", &traf);
    let mdat = build_box(b"mdat", &vec![0u8; 16 * sample_durations.len()]);

    let mut out = ftyp;
    out.extend_from_slice(&moov);
    out.extend_from_slice(&moof);
    out.extend_from_slice(&mdat);
    out
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "reprise-live-verify-{tag}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn extract_verification_meta_from_assets() {
    let doc = json!({
        "status": 0,
        "songList": [{
            "songId": 123456,
            "audioTraits": ["lossy-stereo", "lossless"],
            "assets": [{
                "flavor": "HQ",
                "file-size": 6789190,
                "md5": " 0123456789abcdef0123456789abcdef ",
                "chunks": {
                    "chunkSize": 1048576,
                    "hashes": ["0123456789abcdef0123456789abcdef"]
                },
                "metadata": {
                    "itemName": "Demo Song",
                    "artistName": "Demo Artist",
                    "duration": 189000,
                    "sampleRate": 44100,
                    "bitRate": 256
                }
            }]
        }]
    });
    let vmeta = extract_dispatch_verification_meta(Some(&doc));
    assert_eq!(vmeta.duration_ms, Some(189000));
    assert_eq!(vmeta.sample_rate, Some(44100));
    assert_eq!(vmeta.bit_rate, Some(256));
    assert_eq!(
        vmeta.audio_traits,
        vec!["lossy-stereo".to_owned(), "lossless".to_owned()]
    );
    assert_eq!(vmeta.asset_file_size, Some(6789190));
    assert_eq!(
        vmeta.asset_md5.as_deref(),
        Some("0123456789abcdef0123456789abcdef")
    );
    assert_eq!(vmeta.chunks.chunk_size, 1048576);
    assert_eq!(vmeta.chunks.hash_count, 1);
    assert_eq!(vmeta.chunks.source, "asset");
    assert_eq!(vmeta.assets_count, 1);

    let dict = vmeta.to_dict();
    assert_eq!(dict.get("duration_ms"), Some(&Value::from(189000)));
    assert_eq!(
        dict.get("chunks")
            .and_then(|chunks| chunks.get("source"))
            .and_then(Value::as_str),
        Some("asset")
    );
}

#[test]
fn extract_verification_meta_from_item_chunks_and_defaults() {
    let item_doc = json!({
        "songList": [{
            "metadata": {
                "durationInMillis": 1000,
                "bit-rate": 128
            },
            "chunks": {
                "chunkSize": 512,
                "hashes": ["a", "  ", "b"]
            }
        }]
    });
    let vmeta = extract_dispatch_verification_meta(Some(&item_doc));
    assert_eq!(vmeta.duration_ms, Some(1000));
    assert_eq!(vmeta.bit_rate, Some(128));
    assert_eq!(vmeta.sample_rate, None);
    assert_eq!(vmeta.chunks.source, "item");
    assert_eq!(vmeta.chunks.chunk_size, 512);
    assert_eq!(vmeta.chunks.hashes, vec!["a".to_owned(), "b".to_owned()]);
    assert_eq!(vmeta.chunks.hash_count, 2);
    assert_eq!(vmeta.assets_count, 0);

    let hashes_only = json!({"hashes": ["x", "y"]});
    let vmeta = extract_dispatch_verification_meta(Some(&hashes_only));
    assert_eq!(vmeta.chunks.source, "item");
    assert_eq!(vmeta.chunks.chunk_size, 0);
    assert_eq!(vmeta.chunks.hash_count, 2);

    let empty = extract_dispatch_verification_meta(None);
    assert_eq!(empty.duration_ms, None);
    assert_eq!(empty.chunks.source, "none");
    assert_eq!(empty.chunks.chunk_size, 0);
    assert!(empty.audio_traits.is_empty());
    assert_eq!(empty.assets_count, 0);
}

#[test]
fn verify_chunk_hashes_md5_and_unsupported_format() {
    let dir = temp_dir("chunks");
    let path = dir.join("asset.bin");
    let c1 = vec![b'A'; 64];
    let mut data = c1.clone();
    data.extend_from_slice(&vec![b'B'; 32]);
    std::fs::write(&path, &data).unwrap();
    let h1 = "d289a97565bc2d27ac8b8545a5ddba45".to_owned();
    let h2 = "f0d07aa6ca8fbee5c28c8a84dc9da6e5".to_owned();

    let ok = verify_chunk_hashes(&path, 64, &[h1.clone(), h2.clone()]).unwrap();
    assert!(ok.applicable);
    assert!(ok.ok);
    assert_eq!(ok.checked_chunks, 2);
    assert_eq!(ok.reason, None);

    let bad = verify_chunk_hashes(&path, 64, &[h1.clone(), "0".repeat(32)]).unwrap();
    assert!(bad.applicable);
    assert!(!bad.ok);
    assert_eq!(bad.checked_chunks, 2);
    assert_eq!(bad.mismatches.len(), 1);
    assert_eq!(bad.mismatches[0].chunk, 1);
    assert_eq!(bad.mismatches[0].expected.as_deref(), Some("00000000000000000000000000000000"));
    assert_eq!(
        bad.mismatches[0].actual.as_deref(),
        Some("f0d07aa6ca8fbee5c28c8a84dc9da6e5")
    );

    let unsupported = verify_chunk_hashes(&path, 64, &["not-an-md5".to_owned()]).unwrap();
    assert!(!unsupported.applicable);
    assert!(unsupported.ok);
    assert_eq!(
        unsupported.reason.as_deref(),
        Some("unsupported hash format (expected 32-char hex MD5)")
    );

    let empty = verify_chunk_hashes(&path, 0, &[h1.clone()]).unwrap();
    assert!(!empty.applicable);
    assert!(empty.ok);
    assert_eq!(empty.reason.as_deref(), Some("empty chunks/hashes metadata"));

    // EOF before all declared chunks
    let short = verify_chunk_hashes(&path, 64, &[h1.clone(), h2.clone(), "0".repeat(32)]).unwrap();
    assert!(!short.ok);
    assert_eq!(short.mismatches.len(), 1);
    assert_eq!(short.mismatches[0].chunk, 2);
    assert_eq!(short.mismatches[0].reason.as_deref(), Some("unexpected EOF"));

    // Trailing bytes after the last declared chunk
    let trailing = verify_chunk_hashes(&path, 64, &[h1]).unwrap();
    assert!(!trailing.ok);
    assert_eq!(trailing.mismatches.len(), 1);
    assert_eq!(trailing.mismatches[0].chunk, 1);
    assert_eq!(
        trailing.mismatches[0].reason.as_deref(),
        Some("trailing bytes after last declared chunk")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inspect_mp4_artifact_standard_and_hires_alac() {
    let dir = temp_dir("inspect");
    // 1) Standard 44.1 kHz, 3.0s
    let f1 = dir.join("ok.m4a");
    std::fs::write(
        &f1,
        build_fmp4_sample(44100, 44100, None, &[44100, 44100, 44100], 0, b"alac"),
    )
    .unwrap();
    let info1 = inspect_mp4_artifact(&f1);
    assert_eq!(info1.duration_ms, Some(3000));
    assert_eq!(info1.sample_rate, Some(44100));
    assert_eq!(info1.codec.as_deref(), Some("alac"));
    assert_eq!(info1.moof_count, 1);
    assert_eq!(info1.boxes, vec!["ftyp", "moov", "moof", "mdat"]);
    assert_eq!(info1.bytes, std::fs::metadata(&f1).unwrap().len());

    // 2) Hi-Res 96 kHz ALAC (>65535 Hz 16-bit AudioSampleEntry overflow)
    let f2 = dir.join("hires.m4a");
    std::fs::write(
        &f2,
        build_fmp4_sample(96000, 0, Some(96000), &[96000, 96000], 0, b"alac"),
    )
    .unwrap();
    let info2 = inspect_mp4_artifact(&f2);
    assert_eq!(info2.duration_ms, Some(2000));
    assert_eq!(info2.sample_rate, Some(96000));

    // 3) 48 kHz AAC
    let f3 = dir.join("aac48.m4a");
    std::fs::write(
        &f3,
        build_fmp4_sample(48000, 48000, None, &[48000, 48000], 0, b"mp4a"),
    )
    .unwrap();
    let info3 = inspect_mp4_artifact(&f3);
    assert_eq!(info3.duration_ms, Some(2000));
    assert_eq!(info3.sample_rate, Some(48000));
    assert_eq!(info3.codec.as_deref(), Some("mp4a"));

    // Missing file: zero bytes, no metadata
    let missing = inspect_mp4_artifact(&dir.join("missing.m4a"));
    assert_eq!(missing.bytes, 0);
    assert_eq!(missing.duration_ms, None);
    assert_eq!(missing.sample_rate, None);
    assert_eq!(missing.codec, None);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_downloaded_artifact_warnings_and_hls_sample_rate_rules() {
    let dir = temp_dir("verify");
    let f1 = dir.join("ok.m4a");
    std::fs::write(
        &f1,
        build_fmp4_sample(44100, 44100, None, &[44100, 44100, 44100], 0, b"alac"),
    )
    .unwrap();
    let file_size = std::fs::metadata(&f1).unwrap().len() as i64;

    let ok = verify_downloaded_artifact(
        &f1,
        &VerificationParams {
            declared_duration_ms: Some(3200),
            variant_sample_rate: Some(44100),
            expected_stream_bytes: Some(file_size),
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(ok.ok);
    assert!(ok.warnings.is_empty());
    assert_eq!(ok.actual.duration_ms, Some(3000));
    assert_eq!(ok.actual.sample_rate, Some(44100));
    assert_eq!(ok.declared.sample_rate, Some(44100));

    // Duration mismatch + sample rate mismatch + truncated size -> 3 warnings, file untouched.
    let warn = verify_downloaded_artifact(
        &f1,
        &VerificationParams {
            declared_duration_ms: Some(180000),
            variant_sample_rate: Some(48000),
            expected_stream_bytes: Some(file_size * 10),
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(!warn.ok);
    assert_eq!(warn.warnings.len(), 3);
    assert!(warn.warnings[0].contains("Artifact duration mismatch: actual 3.00s, declared (declared) 180.00s"));
    assert!(warn.warnings[1].contains("Artifact sample rate mismatch: actual 44100 Hz, declared 48000 Hz"));
    assert!(warn.warnings[2].contains("Artifact size is significantly below declared stream size"));
    assert!(f1.exists());

    // 48 kHz HLS AAC ignores legacy 44.1 kHz dispatch sampleRate; direct downloads still check it.
    let f3 = dir.join("aac48.m4a");
    std::fs::write(
        &f3,
        build_fmp4_sample(48000, 48000, None, &[48000, 48000], 0, b"mp4a"),
    )
    .unwrap();
    let hls_aac = verify_downloaded_artifact(
        &f3,
        &VerificationParams {
            declared_duration_ms: Some(2000),
            declared_sample_rate: Some(44100),
            variant_sample_rate: None,
            is_hls_stream: true,
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(hls_aac.ok);
    assert!(hls_aac.warnings.is_empty());
    let direct = verify_downloaded_artifact(
        &f3,
        &VerificationParams {
            declared_duration_ms: Some(2000),
            declared_sample_rate: Some(44100),
            variant_sample_rate: None,
            is_hls_stream: false,
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(!direct.ok);
    assert!(direct
        .warnings
        .iter()
        .any(|warning| warning.to_lowercase().contains("sample rate")));

    // Empty/missing artifact produces the empty-file warning.
    let empty = verify_downloaded_artifact(&dir.join("missing.m4a"), &VerificationParams::default())
        .unwrap();
    assert!(!empty.ok);
    assert_eq!(empty.warnings, vec!["Artifact file is empty (0 bytes)"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_downloaded_artifact_chunk_hash_branches() {
    let dir = temp_dir("verify-chunks");
    let path = dir.join("asset.bin");
    std::fs::write(&path, b"A".repeat(64)).unwrap();
    let h1 = "d289a97565bc2d27ac8b8545a5ddba45".to_owned();
    let chunks = ChunksInfo {
        chunk_size: 64,
        hashes: vec![h1.clone()],
        hash_count: 1,
        source: "asset".to_owned(),
    };

    // HLS streams skip legacy chunk hashes with an explanatory report.
    let hls = verify_downloaded_artifact(
        &path,
        &VerificationParams {
            chunks_info: Some(chunks.clone()),
            is_hls_stream: true,
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(hls.ok);
    let dict = hls.to_dict();
    let chunks_report = dict.get("declared").unwrap().get("chunks").unwrap();
    assert_eq!(chunks_report.get("applicable"), Some(&Value::Bool(false)));
    assert_eq!(chunks_report.get("ok"), Some(&Value::Bool(true)));
    assert_eq!(chunks_report.get("hash_count"), Some(&Value::from(1)));
    assert_eq!(chunks_report.get("chunk_size"), Some(&Value::from(64)));
    assert!(chunks_report
        .get("reason")
        .and_then(Value::as_str)
        .unwrap()
        .contains("HLS decrypted fMP4 stream differs"));

    // Direct asset downloads verify chunk hashes.
    let direct_ok = verify_downloaded_artifact(
        &path,
        &VerificationParams {
            chunks_info: Some(chunks.clone()),
            is_hls_stream: false,
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(direct_ok.ok);
    let chunks_report = direct_ok.to_dict()["declared"]["chunks"].clone();
    assert_eq!(chunks_report.get("applicable"), Some(&Value::Bool(true)));
    assert_eq!(chunks_report.get("checked_chunks"), Some(&Value::from(1)));

    let bad_chunks = ChunksInfo {
        hashes: vec!["0".repeat(32)],
        ..chunks
    };
    let direct_bad = verify_downloaded_artifact(
        &path,
        &VerificationParams {
            chunks_info: Some(bad_chunks),
            is_hls_stream: false,
            ..VerificationParams::default()
        },
    )
    .unwrap();
    assert!(!direct_bad.ok);
    assert!(direct_bad.warnings[0].starts_with("Artifact chunk hash mismatch:"));

    let _ = std::fs::remove_dir_all(&dir);
}
