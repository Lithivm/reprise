//! `reprise verify` CLI 集成测试（离线）。

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run_bin(args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    cmd.stdin(Stdio::null());
    cmd.args(args);
    cmd.output().expect("failed to spawn reprise")
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn temp_file(tag: &str, contents: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-verify-cli-tests-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sample.bin");
    fs::write(&path, contents).unwrap();
    path
}

// md5("abc") = 900150983cd24fb0d6963f7d28e17f72
const ABC_MD5: &str = "900150983cd24fb0d6963f7d28e17f72";

#[test]
fn verify_help_lists_options() {
    let out = run_bin(&["verify", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("--md5"), "{text}");
    assert!(text.contains("--size"), "{text}");
}

#[test]
fn verify_passes_with_correct_md5_and_size() {
    let path = temp_file("pass", b"abc");
    let out = run_bin(&[
        "verify",
        path.to_str().unwrap(),
        "--md5",
        ABC_MD5,
        "--size",
        "3",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn verify_fails_with_wrong_md5() {
    let path = temp_file("wrong-md5", b"abc");
    let out = run_bin(&[
        "verify",
        path.to_str().unwrap(),
        "--md5",
        "00000000000000000000000000000000",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout_str(&out);
    assert!(text.contains("MD5"), "{text}");
    fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn verify_fails_with_wrong_size() {
    let path = temp_file("wrong-size", b"abc");
    let out = run_bin(&["verify", path.to_str().unwrap(), "--size", "99"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout_str(&out);
    assert!(text.contains("size mismatch"), "{text}");
    fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn verify_reports_without_expectations() {
    let path = temp_file("report", b"abc");
    let out = run_bin(&["verify", path.to_str().unwrap(), "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains(ABC_MD5), "{stdout}");
    fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn verify_missing_file_errors() {
    let out = run_bin(&["verify", "no-such-file-here.bin"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("cannot read"), "{err}");
}