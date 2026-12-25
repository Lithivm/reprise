use std::collections::VecDeque;
use std::io::Cursor;

use reprise_runtime::player::{SampleKind, Samples, TrackDecoder};
use symphonia::core::probe::Hint;

fn open_wav(bits: u16, samples: &[i32]) -> TrackDecoder {
    let mut format = Vec::new();
    format.extend(1_u16.to_le_bytes());
    format.extend(wav_format_tail(bits));
    let bytes = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes().into_iter().take(usize::from(bits / 8)))
        .collect::<Vec<_>>();
    let track = open_wav_bytes(&format, &bytes);
    assert_eq!(
        track.source_format().samples,
        SampleKind::Integer {
            valid_bits: u32::from(bits)
        }
    );
    track
}

fn wav_format_tail(bits: u16) -> Vec<u8> {
    let bytes_per_sample = bits / 8;
    let mut format = Vec::new();
    format.extend(1_u16.to_le_bytes());
    format.extend(48_000_u32.to_le_bytes());
    format.extend((48_000 * u32::from(bytes_per_sample)).to_le_bytes());
    format.extend(bytes_per_sample.to_le_bytes());
    format.extend(bits.to_le_bytes());
    format
}

fn open_wav_bytes(format: &[u8], data: &[u8]) -> TrackDecoder {
    let data_len = data.len() as u32;
    let format_len = format.len() as u32;
    let padding = data_len % 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((20 + format_len + data_len + padding).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(format_len.to_le_bytes());
    wav.extend(format);
    wav.extend(b"data");
    wav.extend(data_len.to_le_bytes());
    wav.extend(data);
    wav.resize(wav.len() + padding as usize, 0);
    TrackDecoder::from_source(Box::new(Cursor::new(wav)), &Hint::new()).unwrap()
}

#[test]
fn float_wav_preserves_sample_bits() {
    let mut format = 3_u16.to_le_bytes().to_vec();
    format.extend(wav_format_tail(32));
    let bits = [0x8000_0000_u32, 1, 0x3f00_0001, 0x7fc0_0123];
    let data: Vec<_> = bits.into_iter().flat_map(u32::to_le_bytes).collect();
    let mut track = open_wav_bytes(&format, &data);
    assert_eq!(
        track.source_format().samples,
        SampleKind::Float { lossless: true }
    );
    let Samples::Float(samples) = track.read_block().unwrap().unwrap().samples else {
        panic!("浮点 WAV 返回了整数 PCM");
    };
    assert_eq!(
        samples.into_iter().map(f32::to_bits).collect::<Vec<_>>(),
        bits
    );
}

#[test]
fn wav_24_in_32_preserves_valid_samples() {
    let mut format = 0xfffe_u16.to_le_bytes().to_vec();
    format.extend(wav_format_tail(32));
    format.extend(22_u16.to_le_bytes());
    format.extend(24_u16.to_le_bytes());
    format.extend(4_u32.to_le_bytes());
    format.extend([1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
    let expected = [-8_388_608_i32, -1, 0, 1, 8_388_607];
    let data: Vec<_> = expected
        .into_iter()
        .flat_map(|sample| (sample << 8).to_le_bytes())
        .collect();
    let mut track = open_wav_bytes(&format, &data);
    assert_eq!(
        track.source_format().samples,
        SampleKind::Integer { valid_bits: 24 }
    );
    let Samples::Integer(samples) = track.read_block().unwrap().unwrap().samples else {
        panic!("整数 WAV 返回了浮点 PCM");
    };
    assert_eq!(samples, expected);
}

fn decode_wav(bits: u16, samples: &[i32]) -> Vec<i32> {
    let mut decoder = open_wav(bits, samples);
    let mut samples_out = Vec::new();
    while let Some(block) = decoder.read_block().unwrap() {
        assert_eq!(block.start_frame, samples_out.len() as u64);
        let Samples::Integer(samples) = block.samples else {
            panic!("整数 WAV 返回了浮点 PCM");
        };
        samples_out.extend(samples);
    }
    samples_out
}

#[test]
fn wav_seek_crops_the_packet_to_the_requested_frame() {
    let input: Vec<_> = (0..8_200).collect();
    let mut decoder = open_wav(24, &input);
    for target in [5_001, 17, 4_097] {
        assert_eq!(decoder.seek_frame(target).unwrap(), target);
        let block = decoder.read_block().unwrap().unwrap();
        assert_eq!(block.start_frame, target);
        let Samples::Integer(samples) = block.samples else {
            panic!("整数 WAV 返回了浮点 PCM");
        };
        assert_eq!(
            samples,
            input[target as usize..target as usize + samples.len()]
        );
    }
    assert_eq!(decoder.seek_frame(u64::MAX).unwrap(), input.len() as u64);
    assert!(decoder.read_block().unwrap().is_none());
}

#[derive(Default)]
struct MockOutput {
    pending: VecDeque<Option<i32>>,
    position: usize,
    active: bool,
}

impl MockOutput {
    fn start(&mut self, pcm: &[i32], block_size: usize) {
        assert!(!self.active);
        self.pending.extend(
            pcm[self.position..]
                .iter()
                .copied()
                .map(Some)
                .chain(std::iter::repeat(None))
                .take(block_size),
        );
        self.active = true;
    }

    fn consume(&mut self, frames: usize) -> Vec<i32> {
        assert!(self.active);
        (0..frames)
            .map(|_| match self.pending.pop_front().unwrap() {
                Some(sample) => {
                    self.position += 1;
                    sample
                }
                None => 0,
            })
            .collect()
    }

    fn stop(&mut self) {
        self.active = false;
        self.pending.clear();
    }

    fn seek(&mut self, position: usize) {
        self.stop();
        self.position = position;
    }

    fn finish_if_drained(&mut self, source_frames: usize) {
        if self.position == source_frames {
            self.stop();
        }
    }
}

#[test]
fn integer_wav_round_trips_through_mock_output() {
    for bits in [16, 24, 32] {
        let min = i32::MIN >> (32 - bits);
        let max = i32::MAX >> (32 - bits);
        let samples = [min, -1, 0, 1, max];
        let pcm = decode_wav(bits, &samples);
        let mut output = MockOutput::default();
        output.start(&pcm, samples.len());
        assert_eq!(output.position, 0);
        assert_eq!(output.consume(samples.len()), samples);
    }
}

#[test]
fn pause_and_seek_discard_pending_frames_before_restarting() {
    let pcm = decode_wav(32, &[1, 2, 3, 4, 5, 6]);
    let mut output = MockOutput::default();
    output.start(&pcm, 4);
    assert_eq!(output.consume(1), [1]);
    output.stop();
    assert_eq!(output.position, 1);
    assert!(output.pending.is_empty());
    output.start(&pcm, 4);
    assert_eq!(output.consume(1), [2]);
    output.seek(4);
    output.start(&pcm, 4);
    assert_eq!(output.consume(4), [5, 6, 0, 0]);
    assert_eq!(output.position, 6);
}

#[test]
fn natural_end_waits_for_the_last_valid_frame() {
    let pcm = decode_wav(24, &[1, 2, 3]);
    let mut output = MockOutput::default();
    output.start(&pcm, 4);
    assert_eq!(output.consume(2), [1, 2]);
    output.finish_if_drained(pcm.len());
    assert!(output.active);
    assert_eq!(output.consume(1), [3]);
    output.finish_if_drained(pcm.len());
    assert!(!output.active);
}

/// 真 ASIO 驱动播放验收：`REPRISE_ASIO_TEST_DRIVER` 指定驱动名时只测该驱动，
/// 否则取本机第一个 ASIO 端点；驱动不可用/加载失败时跳过（不依赖 CI 硬件）。
#[cfg(all(windows, feature = "asio"))]
#[test]
#[ignore = "真 ASIO 驱动验收：手动 --ignored 运行"]
fn asio_gui_playback_smoke() {
    use std::{fs, thread, time::Duration};
    use reprise_runtime::player::{list_endpoints, is_asio_endpoint, OutputPreference, Player, QueueTrack};

    let driver = match std::env::var("REPRISE_ASIO_TEST_DRIVER") {
        Ok(driver) => driver,
        Err(_) => {
            let Ok((endpoints, _)) = list_endpoints() else { return };
            let Some(endpoint) = endpoints.iter().find(|e| is_asio_endpoint(&e.id)) else { return };
            endpoint.id.trim_start_matches("asio:").to_owned()
        }
    };
    if driver.is_empty() { return; }

    let path = std::env::temp_dir().join(format!("reprise-asio-smoke-{}.wav", std::process::id()));
    let rate = 48_000_u32;
    let frames = rate * 2;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + frames * 4).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 4).to_le_bytes());
    wav.extend(4_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((frames * 4).to_le_bytes());
    for i in 0..frames {
        let v = ((i as f32 * 0.01).sin() * 8000.0) as i16;
        wav.extend(v.to_le_bytes());
        wav.extend(v.to_le_bytes());
    }
    fs::write(&path, &wav).unwrap();

    let mut player = Player::default();
    let endpoint = format!("asio:{driver}");
    player.update_output(&endpoint, OutputPreference::Exclusive, 100);
    player.play(
        vec![QueueTrack { path: path.clone(), title: "smoke".into() }].into(),
        0,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        thread::sleep(Duration::from_millis(50));
        player.update_output(&endpoint, OutputPreference::Exclusive, 100);
        let snapshot = player.snapshot();
        if snapshot.error.is_some() || snapshot.finished || std::time::Instant::now() >= deadline {
            assert!(snapshot.error.is_none(), "ASIO 播放报错: {:?}", snapshot.error);
            assert!(snapshot.finished, "ASIO 播放未在 10 秒内完成");
            assert_eq!(snapshot.position, u64::from(frames));
            break;
        }
    }
    player.stop();
    let _ = fs::remove_file(&path);
}
