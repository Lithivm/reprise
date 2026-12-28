//! agent 友好契约的端到端测试：结构化错误、schema、env、批量/分页/部分失败。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn reprise() -> Command {
    Command::new(env!("CARGO_BIN_EXE_reprise"))
}

fn run(args: &[&str]) -> Output {
    reprise()
        .stdin(Stdio::null())
        .args(args)
        .output()
        .expect("failed to spawn reprise")
}

fn run_stdin(args: &[&str], input: &str) -> Output {
    let mut child = reprise()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(args)
        .spawn()
        .expect("failed to spawn reprise");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "expected valid JSON on stdout: {e}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../reprise-runtime/tests/fixtures/player")
        .join(name)
}

fn setup_two_albums(tag: &str) -> (PathBuf, String, String) {
    let dir = std::env::temp_dir().join(format!("reprise-agent-cli-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for i in 0..2 {
        let root = dir.join(format!("music{i}"));
        fs::create_dir_all(&root).unwrap();
        for suffix in ["1", "2"] {
            fs::copy(fixture("flac24.flac"), root.join(format!("{suffix}.flac"))).unwrap();
        }
    }
    let config = dir.join("reprise.toml");
    fs::write(&config, "[defaults]\nout = \"downloads\"\n").unwrap();
    let state = dir.join("state");
    let config_s = config.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    for i in 0..2 {
        let root = dir.join(format!("music{i}"));
        let out = reprise()
            .current_dir(&dir)
            .stdin(Stdio::null())
            .args([
                "--config",
                &config_s,
                "library",
                "roots",
                "--add",
                root.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let out = reprise()
        .current_dir(&dir)
        .stdin(Stdio::null())
        .args([
            "--config",
            &config_s,
            "library",
            "scan",
            "--state",
            &state_s,
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    // 每专辑 2 曲才会物化为独立专辑卡（单曲组归入 unknown 卡）。
    for (i, album) in ["Album A", "Album B"].iter().enumerate() {
        for suffix in ["1", "2"] {
            let audio = dir.join(format!("music{i}/{suffix}.flac"));
            let out = reprise()
                .current_dir(&dir)
                .stdin(Stdio::null())
                .args([
                    "--config",
                    &config_s,
                    "library",
                    "edit",
                    "--state",
                    &state_s,
                    audio.to_str().unwrap(),
                    "--album",
                    album,
                    "--title",
                    album,
                    "--json",
                ])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        }
    }
    (dir, config_s, state_s)
}

#[test]
fn json_errors_are_single_documents_with_codes() {
    // 用法错误 → 2
    let out = run(&["--json", "no-such-command"]);
    assert_eq!(out.status.code(), Some(2));
    let v = json(&out);
    assert_eq!(v["ok"], false);
    assert_eq!(v["exit_code"], 2);
    assert_eq!(v["error"]["code"], "usage_error");
    assert!(v["error"]["hint"].is_string());

    // 配置错误 → 2
    let out = run(&["--json", "--config", "missing.toml", "library", "list"]);
    assert_eq!(out.status.code(), Some(2));
    let v = json(&out);
    assert_eq!(v["error"]["code"], "config_error");

    // 动作失败（确认守卫）→ 1
    let out = run(&["--json", "library", "delete", "--album-key", "x"]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "confirmation_required");
    assert!(v["error"]["hint"].as_str().unwrap().contains("--yes"));

    // 用法错误（枚举值受限）→ 2
    let out = run(&["--json", "artist", "123", "--source", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let v = json(&out);
    assert_eq!(v["error"]["code"], "usage_error");

    // 动作失败（非法参数组合）→ 1
    let out = run(&["--json", "library", "batch-edit", "--path", "x"]);
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["error"]["code"], "invalid_argument");
}

#[test]
fn schema_is_machine_readable_and_in_sync_with_clap() {
    let out = run(&["--json", "schema"]);
    assert_eq!(out.status.code(), Some(0));
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["schema_version"], 1);
    assert_eq!(v["exit_codes"]["config_or_usage"], 2);
    let globals = v["global_options"].as_array().unwrap();
    assert!(globals.iter().any(|a| a["long"] == "json" && a["global"] == true));
    let commands = v["commands"].as_array().unwrap();
    for name in ["run", "library", "artist", "update", "schema", "env"] {
        assert!(commands.iter().any(|c| c["name"] == name), "missing {name}");
    }
    let artist = commands.iter().find(|c| c["name"] == "artist").unwrap();
    let source = artist["args"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "source")
        .unwrap();
    assert!(source["possible_values"]
        .as_array()
        .unwrap()
        .contains(&Value::from("apple")));
}

#[test]
fn env_reports_absolute_paths_and_config_isolation() {
    let out = run(&["--json", "env"]);
    assert_eq!(out.status.code(), Some(0));
    let v = json(&out);
    assert_eq!(v["ok"], true);
    assert_eq!(v["gui_config_shared"], false);
    for key in ["cwd", "config", "state", "library_db", "out"] {
        let s = v[key].as_str().unwrap_or_else(|| panic!("missing {key}: {v}"));
        assert!(Path::new(s).is_absolute(), "{key} is not absolute: {s}");
    }
}

#[test]
fn library_list_pagination_and_stdin_batch_failure_normalization() {
    let (dir, config_s, state_s) = setup_two_albums("pagination");
    let run_in = |args: &[&str]| -> Output {
        reprise()
            .current_dir(&dir)
            .stdin(Stdio::null())
            .args(args)
            .output()
            .unwrap()
    };

    let out = run_in(&[
        "--config",
        &config_s,
        "library",
        "list",
        "--state",
        &state_s,
        "--limit",
        "1",
        "--offset",
        "0",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let page = json(&out);
    assert_eq!(page["total"], 2);
    assert_eq!(page["offset"], 0);
    assert_eq!(page["albums"].as_array().unwrap().len(), 1);
    assert_eq!(page["has_more"], true);

    let out = run_in(&[
        "--config",
        &config_s,
        "library",
        "list",
        "--state",
        &state_s,
        "--limit",
        "1",
        "--offset",
        "1",
        "--json",
    ]);
    let page = json(&out);
    assert_eq!(page["has_more"], false);

    // stdin 批量删除不存在的文件：部分失败归一化到 errors。
    let missing = dir.join("no-such.flac");
    let out = run_stdin(
        &[
            "--config",
            &config_s,
            "library",
            "delete",
            "--state",
            &state_s,
            "--paths-from",
            "-",
            "--yes",
            "--json",
        ],
        &format!("{}\n", missing.display()),
    );
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["ok"], false);
    assert_eq!(v["errors"][0]["subject"].as_str(), Some(missing.to_str().unwrap()));
    assert!(v["errors"][0]["message"].as_str().is_some());
}

#[test]
fn artist_accepts_multiple_ids_from_stdin() {
    let out = run_stdin(
        &[
            "--json",
            "artist",
            "--source",
            "apple",
            "--ids-from",
            "-",
            "--albums",
            "bogus",
        ],
        "# comment\n123\n456\n",
    );
    // 先做参数校验，不必触网；返回结构化错误。
    assert_eq!(out.status.code(), Some(1));
    let v = json(&out);
    assert_eq!(v["error"]["code"], "invalid_argument");
}
