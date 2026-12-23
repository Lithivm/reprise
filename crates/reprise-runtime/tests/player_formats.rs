use std::io::{Cursor, ErrorKind};
use std::path::Path;

use reprise_runtime::player::{SampleKind, Samples, TrackDecoder};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_OPUS};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

fn try_open(bytes: &'static [u8], gapless: bool) -> Result<Box<dyn FormatReader>, Error> {
    symphonia::default::get_probe()
        .format(
            &Hint::new(),
            MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default()),
            &FormatOptions {
                enable_gapless: gapless,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map(|probed| probed.format)
}

fn open(bytes: &'static [u8], gapless: bool) -> Box<dyn FormatReader> {
    try_open(bytes, gapless).unwrap()
}

#[test]
fn alac32_escape_frame_preserves_all_sample_bits() {
    let mut format = open(include_bytes!("fixtures/player/alac32.caf"), false);
    let params = &format.default_track().unwrap().codec_params;
    assert_eq!(params.extra_data.as_ref().unwrap()[5], 32);
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .unwrap();
    let packet = format.next_packet().unwrap();
    let decoded = decoder.decode(&packet).unwrap();
    let mut pcm = SampleBuffer::<i32>::new(decoded.capacity() as u64, *decoded.spec());
    pcm.copy_interleaved_ref(decoded);
    assert_eq!(
        pcm.samples(),
        [i32::MIN, -257, -1, 0, 1, 257, i32::MAX].repeat(8)
    );
}

#[test]
fn alac32_m4a_compressed_frames_and_seek_preserve_all_sample_bits() {
    let mut format = open(
        include_bytes!("fixtures/player/alac32-compressed.m4a"),
        false,
    );
    assert_eq!(format.next_packet().unwrap().data[2] & 0b10, 0);

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/alac32-compressed.m4a");
    let mut decoder = TrackDecoder::open(&fixture).unwrap();
    let source = decoder.source_format();
    assert_eq!(source.samples, SampleKind::Integer { valid_bits: 32 });
    assert_eq!(source.signal.rate, 48_000);
    assert_eq!(source.signal.channels.count(), 2);
    assert_eq!(decoder.frame_count(), Some(8_192));
    let expected: Vec<_> = (0..8_192i64)
        .flat_map(|frame| {
            [
                (frame - 4096) * 511_999,
                i64::from(i32::MAX) - frame * 511_997,
            ]
        })
        .map(|sample| i32::try_from(sample).unwrap())
        .collect();
    let mut decoded = Vec::new();
    while let Some(block) = decoder.read_block().unwrap() {
        assert_eq!(block.start_frame, decoded.len() as u64 / 2);
        let Samples::Integer(samples) = block.samples else {
            panic!("ALAC 返回了浮点 PCM");
        };
        decoded.extend(samples);
    }
    assert!(decoded == expected, "32 位 ALAC 样本有差异");
    assert_eq!(decoder.seek_frame(4_123).unwrap(), 4_123);
    let block = decoder.read_block().unwrap().unwrap();
    assert_eq!(block.start_frame, 4_123);
    let Samples::Integer(samples) = block.samples else {
        panic!("ALAC 返回了浮点 PCM");
    };
    assert_eq!(samples, expected[4_123 * 2..]);
}

#[test]
fn flac24_preserves_extreme_and_low_bits() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/flac24.flac");
    let mut decoder = TrackDecoder::open(&fixture).unwrap();
    assert_eq!(
        decoder.source_format().samples,
        SampleKind::Integer { valid_bits: 24 }
    );
    assert_eq!(decoder.frame_count(), Some(56));
    let block = decoder.read_block().unwrap().unwrap();
    let Samples::Integer(samples) = block.samples else {
        panic!("FLAC 返回了浮点 PCM");
    };
    let expected = [i32::MIN, -257, -1, 0, 1, 257, i32::MAX].map(|value| value >> 8);
    assert_eq!(samples, expected.repeat(8));
    assert!(decoder.read_block().unwrap().is_none());
}

#[test]
fn flac32_explicit_frame_bit_depth_is_not_supported() {
    let flac = include_bytes!("fixtures/player/flac32.flac");
    assert!(matches!(
        try_open(flac, false),
        Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof
    ));
}

fn lossy_frames(bytes: &'static [u8], gapless: bool) -> (usize, u32, u32) {
    let mut format = open(bytes, gapless);
    let params = &format.default_track().unwrap().codec_params;
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .unwrap();
    let mut frames = 0;
    let mut front_trim = 0;
    let mut back_trim = 0;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(error) => panic!("{error}"),
        };
        front_trim += packet.trim_start();
        back_trim += packet.trim_end();
        frames += decoder.decode(&packet).unwrap().frames();
    }
    (frames, front_trim, back_trim)
}

#[test]
fn mp3_gapless_trims_encoder_delay_and_padding() {
    let mp3 = include_bytes!("fixtures/player/gapless.mp3");
    let (raw, _, _) = lossy_frames(mp3, false);
    let (trimmed, delay, padding) = lossy_frames(mp3, true);
    assert_eq!(trimmed, 5_000);
    assert!(delay > 0 && padding > 0);
    assert_eq!(raw, trimmed + (delay + padding) as usize);
}

#[test]
fn mp3_file_seek_preserves_gapless_frame_numbering() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    let mut decoder = TrackDecoder::open(&fixture).unwrap();
    assert_eq!(
        decoder.source_format().samples,
        SampleKind::Float { lossless: false }
    );
    let mut original = Vec::new();
    while let Some(block) = decoder.read_block().unwrap() {
        assert_eq!(block.start_frame, original.len() as u64);
        let Samples::Float(samples) = block.samples else {
            panic!("MP3 返回了整数 PCM");
        };
        original.extend(samples);
    }
    assert_eq!(original.len(), 5_000);
    let target = 3_001;
    assert_eq!(decoder.seek_frame(target).unwrap(), target);
    let block = decoder.read_block().unwrap().unwrap();
    assert_eq!(block.start_frame, target);
    let Samples::Float(samples) = block.samples else {
        panic!("MP3 返回了整数 PCM");
    };
    assert_eq!(
        samples,
        original[target as usize..target as usize + samples.len()]
    );
    assert_eq!(decoder.seek_frame(u64::MAX).unwrap(), 5_000);
    assert!(decoder.read_block().unwrap().is_none());
}

#[test]
fn aac_m4a_gapless_option_leaves_delay_and_padding() {
    let aac = include_bytes!("fixtures/player/gapless.m4a");
    let raw = lossy_frames(aac, false);
    let gapless = lossy_frames(aac, true);
    assert_eq!(gapless, raw);
    assert_eq!(gapless, (6_144, 0, 0));
}

#[test]
fn aac_m4a_runtime_applies_edit_window_before_frame_seek() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.m4a");
    let mut decoder = TrackDecoder::open(&fixture).unwrap();
    assert_eq!(decoder.frame_count(), Some(5_000));
    let mut original = Vec::new();
    while let Some(block) = decoder.read_block().unwrap() {
        assert_eq!(block.start_frame, original.len() as u64);
        let Samples::Float(samples) = block.samples else {
            panic!("AAC 返回了整数 PCM")
        };
        original.extend(samples);
    }
    assert_eq!(original.len(), 5_000);
    let target = 3_001;
    assert_eq!(decoder.seek_frame(target).unwrap(), target);
    let block = decoder.read_block().unwrap().unwrap();
    assert_eq!(block.start_frame, target);
    let Samples::Float(samples) = block.samples else {
        panic!("AAC 返回了整数 PCM")
    };
    assert_eq!(
        samples,
        original[target as usize..target as usize + samples.len()]
    );
}

#[test]
fn ogg_opus_is_recognized_without_a_registered_decoder() {
    let format = open(include_bytes!("fixtures/player/opus.ogg"), true);
    let params = &format.default_track().unwrap().codec_params;
    assert_eq!(params.codec, CODEC_TYPE_OPUS);
    assert!(matches!(
        symphonia::default::get_codecs().make(params, &DecoderOptions::default()),
        Err(Error::Unsupported(_))
    ));
}
