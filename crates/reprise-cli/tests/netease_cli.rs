//! `reprise netease` CLI 集成测试（离线：仅帮助/错误路径，不发真实请求）。

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run_bin(args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    cmd.stdin(Stdio::null());
    // 隔离宿主环境变量，避免干扰凭据解析。
    cmd.env_remove("NETEASE_PASSWORD");
    cmd.args(args);
    cmd.output().expect("failed to spawn reprise")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-netease-cli-tests-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn netease_help_lists_subcommands() {
    let out = run_bin(&["netease", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    for sub in ["login", "search", "playlist", "album", "song", "logout"] {
        assert!(text.contains(sub), "help missing {sub}: {text}");
    }
}

#[test]
fn netease_download_rejects_unknown_level() {
    let state = temp_dir("level");
    let out = run_bin(&[
        "netease",
        "song",
        "123",
        "--level",
        "ultra",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("未知音质"), "{err}");
    fs::remove_dir_all(&state).ok();
}

#[test]
fn netease_login_cookie_file_missing_errors() {
    let state = temp_dir("cookie-missing");
    let out = run_bin(&[
        "netease",
        "login",
        "--cookie-file",
        state.join("no-such-cookie.txt").to_str().unwrap(),
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("cookie file"), "{err}");
    fs::remove_dir_all(&state).ok();
}

#[test]
fn netease_login_cellphone_without_secret_errors() {
    // 无 --captcha 且 stdin 为空（Stdio::null）→ 应报「无密码提供」。
    let state = temp_dir("cellphone-no-secret");
    let out = run_bin(&[
        "netease",
        "login",
        "--cellphone",
        "13800000000",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("no password") || err.contains("密码"), "{err}");
    fs::remove_dir_all(&state).ok();
}

