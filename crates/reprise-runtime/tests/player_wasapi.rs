#![cfg(windows)]

use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use reprise_runtime::player::{
    OutputMode, OutputReason, Playback, PlaybackSnapshot, Player, QueueTrack, RenderStream,
    SampleKind, SourceFormat,
};
use symphonia::core::{
    audio::{Channels, SignalSpec},
    codecs::CODEC_TYPE_PCM_S32LE,
};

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
    assert_eq!(player.current().unwrap().title, "第二曲");
    assert!(player.can_step(-1));
    assert!(!player.can_step(1));
}
