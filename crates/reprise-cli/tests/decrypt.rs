//! `reprise decrypt` 端到端测试：合成 NCM 文件 → 拉起真实二进制解密 → 校验输出文件。
//!
//! 与 binary.rs 一致：通过 `CARGO_BIN_EXE_reprise` 拉起真实二进制，stdin 置 null（非交互）。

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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-decrypt-tests-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn decrypt_synthetic_ncm_writes_flac() {
    let dir = temp_dir("ncm-happy");
    let ncm = dir.join("song.ncm");
    fs::write(&ncm, reprise_crypto::chinese::synthetic_ncm_for_test()).unwrap();

    let out = run_bin(&["decrypt", ncm.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));

    let flac = dir.join("song.flac");
    assert!(flac.is_file(), "expected {} to exist", flac.display());
    let data = fs::read(&flac).unwrap();
    assert_eq!(&data[..4], b"fLaC", "decrypted output should be FLAC");
}

#[test]
fn decrypt_overwrite_guard() {
    let dir = temp_dir("ncm-overwrite");
    let ncm = dir.join("song.ncm");
    fs::write(&ncm, reprise_crypto::chinese::synthetic_ncm_for_test()).unwrap();

    // 首次解密：成功。
    let out = run_bin(&["decrypt", ncm.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));

    // 再次解密（输出已存在、无 --overwrite）：应失败（退出码 1），不静默覆盖。
    let out = run_bin(&["decrypt", ncm.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));

    // --overwrite：应成功。
    let out = run_bin(&[
        "decrypt",
        ncm.to_str().unwrap(),
        "-o",
        dir.to_str().unwrap(),
        "--overwrite",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
}
// ---- M2b：QMC / KGM v5 / KGG（合成向量见 reprise_crypto::qmc）----

#[test]
fn decrypt_synthetic_qmc_self_contained() {
    // 旧式 ekey 尾部自带密钥：无需任何密钥 flag。
    let dir = temp_dir("qmc-self");
    let file = reprise_crypto::qmc::synthetic_qmc_for_test();
    let qmc = dir.join("song.qmcflac");
    fs::write(&qmc, &file).unwrap();

    let out = run_bin(&["decrypt", qmc.to_str().unwrap(), "-o", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let flac = dir.join("song.flac");
    assert!(flac.is_file(), "expected {} to exist", flac.display());
    assert_eq!(&fs::read(&flac).unwrap()[..4], b"fLaC");
}

#[test]
fn decrypt_synthetic_kgg_with_keys_json() {
    let dir = temp_dir("kgg-keys");
    let (file, hash, ekey) = reprise_crypto::qmc::synthetic_kgg_for_test();
    let kgg = dir.join("song.kgg");
    fs::write(&kgg, &file).unwrap();
    let keys_json = dir.join("keys.json");
    fs::write(&keys_json, format!(r#"{{"{hash}": "{ekey}"}}"#)).unwrap();

    let out = run_bin(&[
        "decrypt",
        kgg.to_str().unwrap(),
        "-o",
        dir.to_str().unwrap(),
        "--keys-json",
        keys_json.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let flac = dir.join("song.flac");
    assert!(flac.is_file(), "expected {} to exist", flac.display());
    assert_eq!(&fs::read(&flac).unwrap()[..4], b"fLaC");
}

#[test]
fn decrypt_kgg_without_keys_fails_with_hint() {
    let dir = temp_dir("kgg-nokeys");
    let (file, _hash, _ekey) = reprise_crypto::qmc::synthetic_kgg_for_test();
    let kgg = dir.join("song.kgg");
    fs::write(&kgg, &file).unwrap();

    let out = run_bin(&[
        "decrypt",
        "--json",
        kgg.to_str().unwrap(),
        "-o",
        dir.to_str().unwrap(),
    ]);
    // 缺密钥 → 退出码 1，JSON 结果中带 audio_hash 与 --ekey 提示。
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(stdout.contains("--ekey"), "stdout: {stdout}");
    assert!(stdout.contains("audio_hash="), "stdout: {stdout}");
}

#[test]
fn decrypt_bad_keys_json_fails_cleanly() {
    let dir = temp_dir("keys-bad");
    let (file, _hash, _ekey) = reprise_crypto::qmc::synthetic_kgg_for_test();
    let kgg = dir.join("song.kgg");
    fs::write(&kgg, &file).unwrap();
    let keys_json = dir.join("keys.json");
    fs::write(&keys_json, "not json").unwrap();

    let out = run_bin(&[
        "decrypt",
        kgg.to_str().unwrap(),
        "-o",
        dir.to_str().unwrap(),
        "--keys-json",
        keys_json.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("keys-json"), "stderr: {}", stderr_str(&out));
}
