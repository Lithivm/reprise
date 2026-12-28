//! P1 搜索/艺人/曲目筛选的离线契约测试（参数解析与早校验，不触网）。

use std::process::{Command, Output, Stdio};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_reprise"))
        .stdin(Stdio::null())
        .args(args)
        .output()
        .expect("failed to spawn reprise")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn search_exposes_album_and_artist_flags() {
    let out = run(&["search", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--include-albums"), "{help}");
    assert!(help.contains("--include-artists"), "{help}");
}

#[test]
fn artist_help_and_offline_validation() {
    let out = run(&["artist", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--albums"), "{help}");
    assert!(help.contains("--tracks"), "{help}");
    assert!(help.contains("--yes"), "{help}");

    let out = run(&["artist", "123", "--source", "bogus"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("unknown source"), "{}", stderr(&out));

    let out = run(&["artist", "123", "--source", "apple", "--albums", "bogus"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("invalid --tracks"), "{}", stderr(&out));
}

#[test]
fn qobuz_and_netease_accept_tracks_and_validate_early() {
    for args in [
        vec!["qobuz", "album", "--help"],
        vec!["netease", "album", "--help"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(0));
        let help = String::from_utf8_lossy(&out.stdout);
        assert!(help.contains("--tracks"), "{help}");
    }
    let out = run(&["qobuz", "album", "123", "--tracks", "0-2"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("invalid --tracks"), "{}", stderr(&out));

    let out = run(&["netease", "album", "123", "--tracks", "bad"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("invalid --tracks"), "{}", stderr(&out));
}

#[test]
fn update_help_and_yes_guard() {
    let out = run(&["update", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("check"), "{help}");
    assert!(help.contains("install"), "{help}");

    let out = run(&["update", "install"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
}
