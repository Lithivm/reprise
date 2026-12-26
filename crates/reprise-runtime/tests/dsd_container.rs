//! DSD 容器对照测试（向量由 `scripts/gen_dsd_fixtures.py` 生成）。

use std::fs::File;
use std::path::PathBuf;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use reprise_runtime::dsd::{DsdStream, DsdVariant};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dsd")
        .join(name)
}

fn expected(channel: &str) -> Vec<u8> {
    std::fs::read(fixture(&format!("expected_ch{channel}.bin"))).unwrap()
}

fn read_all(stream: &mut DsdStream<File>, chunk: usize) -> (Vec<u8>, Vec<u8>) {
    let ch = usize::from(stream.info().channels);
    let mut out = Vec::new();
    let mut all = vec![Vec::new(); ch];
    loop {
        let n = stream.read_bytes(chunk, &mut out).unwrap();
        if n == 0 {
            break;
        }
        assert_eq!(out.len(), n * ch);
        for c in 0..ch {
            for i in 0..n {
                all[c].push(out[c * n + i]);
            }
        }
    }
    (all[0].clone(), all[1].clone())
}

#[test]
fn dsf64_matches_reference_pattern_and_metadata() {
    let mut stream = DsdStream::open(File::open(fixture("dsf64.dsf")).unwrap()).unwrap();
    let info = stream.info();
    assert_eq!(info.variant, DsdVariant::Dsf);
    assert_eq!(info.channels, 2);
    assert_eq!(info.sample_rate, 44_100 * 64);
    assert_eq!(info.samples, expected("0").len() as u64 * 8);
    assert_eq!(info.rate_label(), "DSD64");
    assert_eq!(info.dop_pcm_rate(), 176_400);
    assert_eq!(info.dop_frames(), 512);
    assert!(stream.metadata().is_some());
    let (ch0, ch1) = read_all(&mut stream, 100); // 非块对齐分块读取
    assert_eq!(ch0, expected("0"));
    assert_eq!(ch1, expected("1"));
}

#[test]
fn dsf128_and_dff64_match_reference_pattern() {
    let mut dsf128 = DsdStream::open(File::open(fixture("dsf128.dsf")).unwrap()).unwrap();
    assert_eq!(dsf128.info().rate_label(), "DSD128");
    assert_eq!(dsf128.info().dop_pcm_rate(), 352_800);
    assert!(dsf128.metadata().is_none());
    let (ch0, ch1) = read_all(&mut dsf128, 4096);
    assert_eq!(ch0, expected("0"));
    assert_eq!(ch1, expected("1"));

    let mut dff = DsdStream::open(File::open(fixture("dff64.dff")).unwrap()).unwrap();
    let info = dff.info();
    assert_eq!(info.variant, DsdVariant::Dff);
    assert_eq!(info.channels, 2);
    assert_eq!(info.sample_rate, 44_100 * 64);
    assert_eq!(info.rate_label(), "DSD64");
    assert_eq!(info.dop_pcm_rate(), 176_400);
    assert!(dff.metadata().is_some());
    let (ch0, ch1) = read_all(&mut dff, 77);
    assert_eq!(ch0, expected("0"));
    assert_eq!(ch1, expected("1"));
}

#[test]
fn dff_48k_family_without_id3() {
    let mut stream = DsdStream::open(File::open(fixture("dff_no_id3.dff")).unwrap()).unwrap();
    assert_eq!(stream.info().sample_rate, 48_000 * 64);
    assert_eq!(stream.info().rate_label(), "DSD64");
    assert!(stream.metadata().is_none());
    let (ch0, ch1) = read_all(&mut stream, 512);
    assert_eq!(ch0, expected("0"));
    assert_eq!(ch1, expected("1"));
}

#[test]
fn seek_matches_sequential_read_for_both_containers() {
    for name in ["dsf64.dsf", "dff64.dff"] {
        let mut seq = DsdStream::open(File::open(fixture(name)).unwrap()).unwrap();
        let (ch0, ch1) = read_all(&mut seq, 4096);
        let mut seeked = DsdStream::open(File::open(fixture(name)).unwrap()).unwrap();
        for (start, len) in [(0usize, 64usize), (37, 123), (500, 200), (1000, 24)] {
            seeked.seek_bytes(start as u64).unwrap();
            let mut out = Vec::new();
            assert_eq!(seeked.read_bytes(len, &mut out).unwrap(), len);
            assert_eq!(out.len(), len * 2);
            for i in 0..len {
                assert_eq!(out[i], ch0[start + i], "{name} ch0 at {start}+{i}");
                assert_eq!(out[len + i], ch1[start + i], "{name} ch1 at {start}+{i}");
            }
        }
    }
}

#[test]
fn dsf_cross_block_reads_keep_channels_planar() {
    use std::io::Cursor;

    // 构造跨多个 DSF 块的多声道样本，验证 read_bytes 始终输出 ch0[0..n], ch1[0..n]，
    // 而不是在每个块边界把两个通道的片段交替拼接（seek 后非块对齐读取会触发）。
    let block = 4096usize;
    let bytes_per_ch = block * 3 + 576;
    let padded = bytes_per_ch.div_ceil(block) * block;
    let sample = |i: usize, c: usize| ((i * 3 + c * 7 + 11) ^ (i >> 8)) as u8;
    let mut audio = Vec::new();
    for b in 0..padded / block {
        for c in 0..2 {
            for i in b * block..(b + 1) * block {
                let byte = if i < bytes_per_ch {
                    sample(i, c).reverse_bits()
                } else {
                    0x69
                };
                audio.push(byte);
            }
        }
    }
    // DSF 头：28 字节 DSD 头 + 52 字节 fmt + 12 字节 data 头。
    let mut dsf = Vec::new();
    dsf.extend_from_slice(b"DSD ");
    dsf.extend_from_slice(&28u64.to_le_bytes());
    dsf.extend_from_slice(&(92 + audio.len() as u64).to_le_bytes());
    dsf.extend_from_slice(&0u64.to_le_bytes());
    dsf.extend_from_slice(b"fmt ");
    dsf.extend_from_slice(&52u64.to_le_bytes());
    for v in [1u32, 0, 3, 2, 2_822_400, 1] {
        dsf.extend_from_slice(&v.to_le_bytes());
    }
    dsf.extend_from_slice(&(bytes_per_ch as u64 * 8).to_le_bytes());
    dsf.extend_from_slice(&(block as u32).to_le_bytes());
    dsf.extend_from_slice(&0u32.to_le_bytes());
    dsf.extend_from_slice(b"data");
    dsf.extend_from_slice(&(12 + audio.len() as u64).to_le_bytes());
    dsf.extend_from_slice(&audio);

    let mut stream = DsdStream::open(Cursor::new(dsf)).unwrap();
    for (start, len) in [(4095usize, 4096usize), (8189, 4096), (12287, 577)] {
        stream.seek_bytes(start as u64).unwrap();
        let mut out = Vec::new();
        assert_eq!(stream.read_bytes(len, &mut out).unwrap(), len);
        assert_eq!(out.len(), len * 2);
        for i in 0..len {
            let pos = start + i;
            for c in 0..2 {
                let want = if pos < bytes_per_ch {
                    sample(pos, c)
                } else {
                    0x69
                };
                assert_eq!(out[c * len + i], want, "start={start} len={len} ch{c} i={i}");
            }
        }
    }
}

#[test]
fn library_scan_recognizes_dsf_and_dff() {
    for name in ["dsf64.dsf", "dff64.dff"] {
        let path = fixture(name);
        assert!(reprise_runtime::library::metadata::is_supported_audio(&path));
        let meta = reprise_runtime::library::metadata::read_meta(&path).unwrap();
        assert_eq!(meta.format, if name.ends_with(".dsf") { "dsf" } else { "dff" });
        assert_eq!(meta.title, "DSD Pattern");
        assert_eq!(meta.artist, "DSD Artist");
        assert_eq!(meta.album, "DSD Album");
        assert_eq!(meta.sample_rate, Some(44_100 * 64));
        assert_eq!(meta.duration_ms, Some(3));
    }
}

#[test]
fn loudness_scan_skips_dsd() {
    let path = fixture("dsf64.dsf").to_string_lossy().into_owned();
    let result = reprise_runtime::library::measure_album(
        &[(path, "DSD Pattern".into())],
        4,
        None,
        None,
    )
    .unwrap();
    assert_eq!(result.tracks.len(), 1);
    assert!(result.tracks[0]
        .error
        .as_deref()
        .is_some_and(|e| e.contains("DSD 不支持响度扫描")));
    assert_eq!(result.tracks[0].integrated_lufs, None);
}

#[test]
fn truncated_dsf_is_rejected() {
    assert!(DsdStream::open(File::open(fixture("dsf_truncated.dsf")).unwrap()).is_err());
}

#[test]
fn embedded_id3_is_readable() {
    // DSF 由 lofty 原生支持（含标签与属性）。
    let tagged = lofty::read_from_path(fixture("dsf64.dsf")).unwrap();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag()).unwrap();
    assert_eq!(tag.get_string(ItemKey::TrackTitle), Some("DSD Pattern"));
    assert_eq!(tag.get_string(ItemKey::TrackArtist), Some("DSD Artist"));
    assert_eq!(tag.get_string(ItemKey::AlbumTitle), Some("DSD Album"));

    // DFF 的 'ID3 ' 块由零依赖最小解析器读取。
    let stream = DsdStream::open(File::open(fixture("dff64.dff")).unwrap()).unwrap();
    let tags = reprise_runtime::dsd::parse_id3v2(stream.metadata().unwrap());
    assert_eq!(tags.title, "DSD Pattern");
    assert_eq!(tags.artist, "DSD Artist");
    assert_eq!(tags.album, "DSD Album");
}
