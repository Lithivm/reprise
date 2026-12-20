//! `reprise search` CLI 集成测试（离线：仅帮助/错误路径，不发真实请求）。

use std::process::{Command, Output, Stdio};

fn run_bin(args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    cmd.stdin(Stdio::null());
    cmd.env_remove("QOBUZ_APP_ID")
        .env_remove("QOBUZ_APP_SECRET");
    cmd.args(args);
    cmd.output().expect("failed to spawn reprise")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn search_help_lists_options() {
    let out = run_bin(&["search", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("--source"), "{text}");
    assert!(text.contains("--limit"), "{text}");
}

#[test]
fn search_rejects_unknown_source_before_network() {
    // 未知源在构建 HTTP 客户端之前就报错（无网络依赖）。
    let out = run_bin(&["search", "whatever", "--source", "tidal"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("unknown source"), "{err}");
}