//! DoP 1.1 直通链路的位精确与约束测试（不依赖真实 DAC）。

use std::fs;
use std::path::Path;

use reprise_runtime::player::{OutputMode, OutputPath, SampleKind, Samples, TrackDecoder};

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/dsd")
        .join(name)
}

fn read_all(path: &Path) -> Vec<i32> {
    let mut decoder = TrackDecoder::open(path).unwrap();
    let source = decoder.source_format();
    assert!(source.dop);
    assert_eq!(source.samples, SampleKind::Integer { valid_bits: 24 });
    assert_eq!(source.signal.channels.count(), 2);
    assert_eq!(source.signal.rate, 176_400);
    assert_eq!(decoder.frame_count(), Some(512));
    let mut out = Vec::new();
    while let Some(block) = decoder.read_block().unwrap() {
        let Samples::Integer(samples) = block.samples else {
            panic!("DoP 应输出 24-bit 整数采样");
        };
        assert_eq!(block.start_frame, (out.len() / 2) as u64);
        out.extend(samples);
    }
    assert_eq!(out.len(), 512 * 2);
    out
}

#[test]
fn dop_packs_dsf_and_dff_bit_exact() {
    let expected_ch0 = fs::read(fixture("expected_ch0.bin")).unwrap();
    let expected_ch1 = fs::read(fixture("expected_ch1.bin")).unwrap();
    for name in ["dsf64.dsf", "dff64.dff"] {
        let packed = read_all(&fixture(name));
        for frame in 0..512usize {
            let marker = if frame % 2 == 0 { 0x05 } else { 0xFA };
            let word = packed[frame * 2];
            let other = packed[frame * 2 + 1];
            assert_eq!((word as u32) >> 24, marker, "{name} frame {frame} L marker");
            assert_eq!((other as u32) >> 24, marker, "{name} frame {frame} R marker");
            let d0 = expected_ch0[frame * 2];
            let d1 = expected_ch0[frame * 2 + 1];
            let e0 = expected_ch1[frame * 2];
            let e1 = expected_ch1[frame * 2 + 1];
            assert_eq!(word & 0x00FF_FF00, (i32::from(d0) << 16) | (i32::from(d1) << 8));
            assert_eq!(other & 0x00FF_FF00, (i32::from(e0) << 16) | (i32::from(e1) << 8));
        }
    }
}

#[test]
fn dop_seek_keeps_marker_phase() {
    let path = fixture("dsf64.dsf");
    let full = read_all(&path);
    let mut decoder = TrackDecoder::open(&path).unwrap();
    assert_eq!(decoder.seek_frame(3).unwrap(), 3);
    let Some(block) = decoder.read_block().unwrap() else {
        panic!("seek 后应有数据");
    };
    let Samples::Integer(samples) = block.samples else {
        panic!("DoP 应输出整数采样");
    };
    assert_eq!(block.start_frame, 3);
    assert_eq!(samples.len(), (512 - 3) * 2);
    for i in 0..samples.len() {
        assert_eq!(samples[i], full[3 * 2 + i], "seek 后采样 {i} 应与从头读取一致");
    }
}

#[test]
fn dop_output_path_is_bit_perfect_and_ignores_volume() {
    let source = read_all_source(&fixture("dsf64.dsf"));
    let path = OutputPath {
        mode: OutputMode::Exclusive,
        source,
        container_bits: 32,
        shared_mix_rate: None,
        shared_mix_channels: None,
        shared_mix_mask: None,
        shared_mix_bits: None,
        shared_mix_float: None,
        downmixed: false,
        output_valid_bits: None,
        bound_channels: None,
        device_channels: None,
        replaygain_applied: false,
        fade_applied: false,
            eq_applied: false,
        fallback: None,
    };
    assert!(path.bit_perfect(100));
    assert!(path.bit_perfect(42));
    assert!(path.reasons(42).is_empty());
    // DoP 走 ASIO 24-in-32 直通时同样是位精确。
    let asio = OutputPath {
        mode: OutputMode::Asio,
        ..path
    };
    assert!(asio.bit_perfect(42));
    assert!(asio.reasons(42).is_empty());
}

fn read_all_source(path: &Path) -> reprise_runtime::player::SourceFormat {
    TrackDecoder::open(path).unwrap().source_format()
}
