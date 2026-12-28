//! `reprise library` 二进制级集成测试（离线、非交互、--json 契约）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../reprise-runtime/tests/fixtures/player")
        .join(name)
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-library-cli-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str], cwd: &Path) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .args(args)
        .output()
        .expect("failed to spawn reprise")
}

fn json_of(out: &Output) -> Value {
    assert!(
        out.status.code() == Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("invalid JSON on stdout")
}

fn setup(tag: &str) -> (PathBuf, PathBuf, String, String) {
    let dir = temp_dir(tag);
    let root = dir.join("music");
    fs::create_dir_all(&root).unwrap();
    let audio = root.join("Track.flac");
    fs::copy(fixture("flac24.flac"), &audio).unwrap();
    let config = dir.join("reprise.toml");
    fs::write(&config, "[defaults]\nout = \"downloads\"\n").unwrap();
    let state = dir.join("state");
    let config_s = config.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    // 先写入根目录，再扫描。
    let out = run(
        &["--config", &config_s, "library", "roots", "--add", root.to_str().unwrap(), "--json"],
        &dir,
    );
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    (dir, audio, config_s, state_s)
}

#[test]
fn roots_scan_list_show_search_and_edit() {
    let (dir, audio, config_s, state_s) = setup("basic");
    let out = run(&["--config", &config_s, "library", "scan", "--state", &state_s, "--json"], &dir);
    let report = json_of(&out);
    assert_eq!(report["tracks_seen"].as_u64(), Some(1));
    assert_eq!(report["errors"].as_array().unwrap().len(), 0);

    let out = run(&["--config", &config_s, "library", "list", "--state", &state_s, "--json"], &dir);
    let list = json_of(&out);
    assert_eq!(list["stats"]["albums"].as_u64(), Some(1));
    assert_eq!(list["stats"]["tracks"].as_u64(), Some(1));
    let key = list["albums"][0]["key"].as_str().unwrap().to_owned();

    let out = run(&["--config", &config_s, "library", "show", &key, "--state", &state_s, "--json"], &dir);
    let detail = json_of(&out);
    assert_eq!(detail["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(detail["tracks"][0]["path"].as_str(), audio.to_str());

    let out = run(
        &[
            "--config", &config_s, "library", "edit", audio.to_str().unwrap(),
            "--title", "New Title", "--artist", "New Artist", "--genre", "Jazz",
            "--state", &state_s, "--json",
        ],
        &dir,
    );
    assert_eq!(json_of(&out)["updated"], true);

    let out = run(&["--config", &config_s, "library", "search", "New Title", "--state", &state_s, "--json"], &dir);
    let found = json_of(&out);
    assert_eq!(found["tracks"].as_array().unwrap().len(), 1);

    let out = run(&["--config", &config_s, "library", "show", &key, "--state", &state_s, "--json"], &dir);
    let detail = json_of(&out);
    assert_eq!(detail["tracks"][0]["title"], "New Title");
    assert_eq!(detail["tracks"][0]["artist"], "New Artist");

    let out = run(
        &[
            "--config", &config_s, "library", "batch-edit", "--album-key", &key,
            "--clear-genre", "--state", &state_s, "--json",
        ],
        &dir,
    );
    assert_eq!(json_of(&out)["updated"].as_u64(), Some(1));
    let out = run(&["--config", &config_s, "library", "show", &key, "--state", &state_s, "--json"], &dir);
    assert_eq!(json_of(&out)["tracks"][0]["genre"], "");
}

#[test]
fn roots_add_remove_and_delete_require_yes() {
    let (dir, audio, config_s, state_s) = setup("delete");
    run(&["--config", &config_s, "library", "scan", "--state", &state_s, "--json"], &dir);

    let out = run(
        &["--config", &config_s, "library", "delete", "--path", audio.to_str().unwrap(), "--state", &state_s, "--json"],
        &dir,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--yes"));

    let out = run(
        &["--config", &config_s, "library", "delete", "--path", audio.to_str().unwrap(), "--yes", "--state", &state_s, "--json"],
        &dir,
    );
    let deleted = json_of(&out);
    assert_eq!(deleted["deleted"].as_array().unwrap().len(), 1);
    assert!(!audio.exists());

    let out = run(&["--config", &config_s, "library", "roots", "--remove", dir.join("music").to_str().unwrap(), "--json"], &dir);
    assert_eq!(json_of(&out)["change"]["removed"], true);
}

#[test]
fn loudness_and_cover_reject_bad_args_offline() {
    let (dir, _audio, config_s, state_s) = setup("args");
    run(&["--config", &config_s, "library", "scan", "--state", &state_s, "--json"], &dir);

    let out = run(
        &["--config", &config_s, "library", "loudness", "--album-key", "missing", "--state", &state_s, "--json"],
        &dir,
    );
    assert_eq!(out.status.code(), Some(1));

    let out = run(
        &["--config", &config_s, "library", "cover", "--image", "missing.png", "--state", &state_s, "--json"],
        &dir,
    );
    assert_eq!(out.status.code(), Some(1));
}
