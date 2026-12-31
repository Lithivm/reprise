#![cfg(windows)]

use std::{
    hint::black_box,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use reprise_runtime::player::{
    OutputError, OutputMode, OutputPath, OutputReason, Playback, PlaybackSnapshot, Player,
    QueueTrack, RenderStream, SampleKind, SourceFormat,
};
use symphonia::core::{
    audio::{Channels, SignalSpec},
    codecs::CODEC_TYPE_PCM_S32LE,
};

#[test]
fn signal_path_reports_shared_conversions_and_digital_volume() {
    let source = SourceFormat {
        codec: CODEC_TYPE_PCM_S32LE,
        signal: SignalSpec::new(44_100, Channels::FRONT_LEFT | Channels::FRONT_RIGHT),
        samples: SampleKind::Integer { valid_bits: 24 },
        dop: false,
    };
    let exclusive = OutputPath {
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
    assert!(exclusive.bit_perfect(100));
    assert!(exclusive.reasons(100).is_empty());
    assert!(!exclusive.bit_perfect(99));
    assert_eq!(exclusive.reasons(99), [OutputReason::VolumeApplied]);
    for lossless in [true, false] {
        let mut float = exclusive.clone();
        float.source.samples = SampleKind::Float { lossless };
        assert_eq!(float.bit_perfect(100), lossless);
        assert_eq!(
            float.reasons(100).contains(&OutputReason::LossySource),
            !lossless
        );
    }

    let shared = OutputPath {
        mode: OutputMode::Shared,
        shared_mix_rate: Some(48_000),
        shared_mix_channels: Some(1),
        shared_mix_mask: Some(Channels::FRONT_CENTRE.bits()),
        shared_mix_bits: Some(32),
        shared_mix_float: Some(true),
        fallback: Some(OutputError::UnsupportedFormat),
        ..exclusive
    };
    assert!(!shared.bit_perfect(100));
    assert_eq!(
        shared.reasons(100),
        [
            OutputReason::SharedMode,
            OutputReason::Resampled,
            OutputReason::SampleFormatConverted,
            OutputReason::BitDepthConverted,
            OutputReason::ChannelMapped,
        ],
    );
}

#[test]
fn missing_selected_endpoint_pauses_without_fallback() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/silent-44100-16.wav");
    let mut player = Player::default();
    player.play(
        [QueueTrack {
            path,
            title: "测试曲目".into(),
        }]
        .into(),
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let missing = "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}";
    for _ in 0..2 {
        while player.busy() {
            player.update(missing, true, 100);
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
        let snapshot = player.snapshot();
        assert!(player.paused());
        assert_eq!(
            snapshot.error.as_deref(),
            Some(OutputError::MissingDevice.to_string().as_str())
        );
        assert_eq!(snapshot.position, 0);
        assert!(snapshot.output.is_none());
        assert_eq!(player.selected(), Some(0));
        player.resume();
    }
}

fn wait_finished(playback: &Playback) -> PlaybackSnapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = playback.snapshot();
        if snapshot.finished {
            assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
            return snapshot;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "需要真实播放端点"]
fn local_file_drains_and_reopens_the_same_endpoint() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    for start in [0, 3_001] {
        let playback = Playback::start(path.clone(), endpoint.clone(), true, start, 0).unwrap();
        let snapshot = wait_finished(&playback);
        assert_eq!(snapshot.position, 5_000);
        assert_eq!(snapshot.underruns, 0);
        assert!(snapshot.output.is_some());
    }
}

#[test]
#[ignore = "需要独占不支持 96 kHz/32 位的真实端点"]
fn exclusive_failure_can_open_same_endpoint_in_shared_mode() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let source = SourceFormat {
        codec: CODEC_TYPE_PCM_S32LE,
        signal: SignalSpec::new(96_000, Channels::FRONT_LEFT | Channels::FRONT_RIGHT),
        samples: SampleKind::Integer { valid_bits: 32 },
        dop: false,
    };
    assert!(RenderStream::open(&endpoint, source, false).is_err());
    let mut stream = RenderStream::open(&endpoint, source, true).unwrap();
    assert_eq!(stream.path().mode, OutputMode::Shared);
    assert!(stream
        .path()
        .reasons(100)
        .contains(&OutputReason::SharedMode));
    assert_eq!(
        stream
            .path()
            .reasons(100)
            .contains(&OutputReason::Resampled),
        stream
            .path()
            .shared_mix_rate
            .is_some_and(|rate| rate != 96_000),
    );
    let silence = vec![0; stream.capacity() * stream.block_align()];
    stream.write(&silence).unwrap();
    stream.start().unwrap();
    stream.wait(500).unwrap();
    stream.stop().unwrap();
}

#[test]
#[ignore = "需要真实播放端点"]
fn pause_releases_endpoint_and_resume_preserves_position() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    let playback = Playback::start(path.clone(), endpoint.clone(), true, 0, 0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = playback.snapshot();
        assert!(!snapshot.finished, "{:?}", snapshot.error);
        if snapshot.position > 0 {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    playback.stop();
    let stopped = wait_finished(&playback).position;
    assert!((1..5_000).contains(&stopped));
    let resumed = Playback::start(path, endpoint, true, stopped, 0).unwrap();
    assert_eq!(wait_finished(&resumed).position, 5_000);
}

#[test]
#[ignore = "需要真实播放端点"]
fn shutdown_releases_active_playback_within_deadline() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    let playback = Playback::start(path, endpoint, true, 0, 0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while playback.snapshot().position == 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(playback.shutdown(Duration::from_millis(750)));
}

#[test]
#[ignore = "需要真实播放端点"]
fn album_queue_advances_after_the_current_track_drains() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    let mut player = Player::default();
    player.play(
        [
            QueueTrack {
                path: path.clone(),
                title: "第一曲".into(),
            },
            QueueTrack {
                path,
                title: "第二曲".into(),
            },
        ]
        .into(),
        0,
    );
    assert!(!player.can_step(-1));
    assert!(player.can_step(1));
    let deadline = Instant::now() + Duration::from_secs(5);
    while player.busy() {
        player.update(&endpoint, true, 0);
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(player.snapshot().error.is_none());
    assert_eq!(player.snapshot().position, 5_000);
    assert_eq!(player.snapshot().generation, 1);
    assert_eq!(player.snapshot().underruns, 0);
    assert_eq!(player.current().unwrap().title, "第二曲");
    assert!(player.can_step(-1));
    assert!(!player.can_step(1));
}

#[test]
#[ignore = "需要同时支持 44.1 kHz/16 位和 48 kHz/24-in-32 独占的端点"]
fn format_change_reopens_exclusive_stream_on_the_same_endpoint() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player");
    let tracks = ["silent-44100-16.wav", "silent-48000-24.wav"].map(|name| QueueTrack {
        path: directory.join(name),
        title: name.into(),
    });
    let mut player = Player::default();
    player.play(tracks.into(), 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rates = Vec::new();
    while player.busy() {
        player.update(&endpoint, false, 100);
        let snapshot = player.snapshot();
        if let Some(output) = &snapshot.output {
            assert_eq!(output.mode, OutputMode::Exclusive);
            assert!(output.bit_perfect(100));
            let rate = output.source.signal.rate;
            if rates.last() != Some(&rate) {
                rates.push(rate);
            }
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    let snapshot = player.snapshot();
    assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
    assert_eq!(rates, [44_100, 48_000]);
    assert_eq!(snapshot.generation, 2);
    assert_eq!(snapshot.position, 2_000);
}

#[test]
#[ignore = "需要真实播放端点"]
fn fifty_seeks_and_track_switches_replace_the_active_generation() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/gapless.mp3");
    let mut player = Player::default();
    player.play(
        ["第一曲", "第二曲"]
            .map(|title| QueueTrack {
                path: path.clone(),
                title: title.into(),
            })
            .into(),
        0,
    );
    let mut index = 0;
    let mut frame = 0;
    let mut seed = 71u64;
    for generation in 1..=51 {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            player.update(&endpoint, true, 0);
            let snapshot = player.snapshot();
            assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
            if snapshot.active && snapshot.generation == generation {
                assert_eq!(snapshot.track_index, index);
                assert!((frame..5_000).contains(&snapshot.position));
                break;
            }
            assert!(Instant::now() < deadline, "等待播放代次 {generation} 超时");
            thread::sleep(Duration::from_millis(1));
        }
        if generation == 51 {
            break;
        }
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        if seed & 4 == 0 {
            index ^= 1;
            frame = 0;
            player.select(index);
        } else {
            frame = seed % 2_500;
            player.seek(frame);
        }
    }
    player.stop();
    let deadline = Instant::now() + Duration::from_secs(2);
    while player.busy() {
        player.update(&endpoint, true, 0);
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "需要真实独占端点，并在每个逻辑处理器上启动压力线程"]
fn mmcss_keeps_exclusive_album_playback_responsive_under_load() {
    let endpoint = std::env::var("REPRISE_TEST_AUDIO_ENDPOINT").unwrap();
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/player/silent-44100-16.wav");
    let worker_count = thread::available_parallelism().unwrap().get();
    thread::scope(|scope| {
        let load_until = Instant::now() + Duration::from_secs(5);
        let deadline = load_until + Duration::from_secs(3);
        for _ in 0..worker_count {
            scope.spawn(move || {
                let mut value = 1u64;
                while Instant::now() < load_until {
                    for _ in 0..10_000 {
                        value = black_box(value).wrapping_mul(31).wrapping_add(1);
                    }
                }
            });
        }
        let tracks: Vec<_> = (0..60)
            .map(|index| QueueTrack {
                path: path.clone(),
                title: index.to_string(),
            })
            .collect();
        let mut player = Player::default();
        player.play(tracks.into(), 0);
        let mut advanced_under_load = false;
        while player.busy() {
            player.update(&endpoint, false, 100);
            advanced_under_load |= Instant::now() < load_until && player.snapshot().track_index > 0;
            assert!(Instant::now() < deadline, "负载下播放超时");
            thread::sleep(Duration::from_millis(2));
        }
        let snapshot = player.snapshot();
        assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
        assert!(advanced_under_load);
        assert!(snapshot.mmcss_registered);
        assert_eq!(
            snapshot.output.as_ref().unwrap().mode,
            OutputMode::Exclusive
        );
        assert_eq!(snapshot.generation, 1);
        assert_eq!(snapshot.track_index, 59);
        assert_eq!(snapshot.position, 2_000);
        eprintln!("压力线程数 {worker_count}，欠载 {} 次", snapshot.underruns);
    });
}
