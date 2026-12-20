//! `reprise qobuz` CLI 集成测试（离线：仅帮助/错误路径，不发真实请求）。

use std::fs;
use std::process::{Command, Output, Stdio};
use std::path::PathBuf;

fn run_bin(args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    cmd.stdin(Stdio::null());
    // 隔离宿主环境变量，避免干扰凭据解析测试。
    cmd.env_remove("QOBUZ_APP_ID")
        .env_remove("QOBUZ_APP_SECRET")
        .env_remove("QOBUZ_EMAIL")
        .env_remove("QOBUZ_PASSWORD");
    cmd.args(args);
    cmd.output().expect("failed to spawn reprise")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-qobuz-cli-tests-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn qobuz_help_lists_subcommands() {
    let out = run_bin(&["qobuz", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    for sub in ["login", "search", "album", "track"] {
        assert!(text.contains(sub), "help missing {sub}: {text}");
    }
}

#[test]
fn qobuz_login_requires_app_credentials() {
    let state = temp_dir("login-no-creds");
    let out = run_bin(&[
        "qobuz",
        "login",
        "--email",
        "user@example.com",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("app_id"), "{err}");
    fs::remove_dir_all(&state).ok();
}

#[test]
fn qobuz_login_requires_email() {
    let state = temp_dir("login-no-email");
    let out = run_bin(&[
        "qobuz",
        "login",
        "--app-id",
        "id",
        "--app-secret",
        "secret",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("email missing"), "{err}");
    fs::remove_dir_all(&state).ok();
}

#[test]
fn qobuz_search_requires_login_session() {
    let state = temp_dir("search-no-session");
    let out = run_bin(&[
        "qobuz",
        "search",
        "daft punk",
        "--app-id",
        "id",
        "--app-secret",
        "secret",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("not logged in"), "{err}");
    fs::remove_dir_all(&state).ok();
}

#[test]
fn qobuz_download_requires_login_session() {
    // 下载同样要求登录会话；非法音质由 quality_chain 拒绝（运行时测试覆盖）。
    let state = temp_dir("download-no-session");
    let out = run_bin(&[
        "qobuz",
        "album",
        "xr123",
        "--quality",
        "ultra",
        "--state",
        state.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("not logged in"), "{err}");
    fs::remove_dir_all(&state).ok();
}