//! 二进制级集成测试（agent 契约：非交互、`--json`、语义化退出码、无 TTY）。
//!
//! 通过 `CARGO_BIN_EXE_reprise` 拉起真实二进制；stdin 一律置 null 保证非交互。

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn reprise() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reprise"));
    // 非交互：stdin 置 null（agent 场景无 TTY）。
    cmd.stdin(Stdio::null());
    cmd
}

fn run_bin(args: &[&str]) -> Output {
    reprise().args(args).output().expect("failed to spawn reprise")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reprise-bin-tests-{tag}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn version_and_help() {
    let out = run_bin(&["--version"]);
    assert!(out.status.code() == Some(0));
    assert!(stdout_str(&out).contains("reprise"), "{}", stdout_str(&out));

    let out = run_bin(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let s = stdout_str(&out);
    assert!(s.contains("run"), "{s}");
    assert!(s.contains("--json"), "{s}");

    let out = run_bin(&["run", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout_str(&out).contains("--quality"), "{}", stdout_str(&out));
}

#[test]
fn no_url_exits_1() {
    let out = run_bin(&["run"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("URL"), "{}", stderr_str(&out));
}

#[test]
fn unknown_subcommand_exits_2() {
    let out = run_bin(&["bogus"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn missing_config_exits_2() {
    let out = run_bin(&["--config", "/definitely/not/a/config.toml", "run", "x"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_str(&out).contains("config file not found"), "{}", stderr_str(&out));
}

#[test]
fn invalid_config_key_exits_2() {
    let dir = temp_dir("bad-config");
    let path = dir.join("reprise.toml");
    fs::write(&path, "bogus_key = 1\n").unwrap();
    let out = run_bin(&["--config", path.to_str().unwrap(), "run", "x"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr_str(&out).contains("unknown config key"), "{}", stderr_str(&out));
}

#[test]
fn invalid_config_quality_exits_2() {
    let dir = temp_dir("bad-quality");
    let path = dir.join("reprise.toml");
    fs::write(&path, "[run]\nquality = \"bogus\"\n").unwrap();
    let out = run_bin(&["--config", path.to_str().unwrap(), "run", "x"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn session_show_missing_exits_1() {
    let dir = temp_dir("no-session");
    let out = run_bin(&["session", "show", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("session"), "{}", stderr_str(&out));
}

#[test]
fn session_show_json_success() {
    let dir = temp_dir("session-show");
    fs::write(
        dir.join("session.json"),
        r#"{"guid":"12345678-1234-1234-1234-123456789012","dsid":"123","passwordToken":"tok","storefront":"143441-1,29","cookies":[]}"#,
    )
    .unwrap();
    let out = run_bin(&["session", "show", "--json", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    // stdout 是合法 JSON 且含 guid 字段。
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).expect("valid json");
    assert!(parsed.get("guid").is_some(), "{}", stdout_str(&out));
}

#[test]
fn classic_derive_missing_exits_1() {
    let out = run_bin(&["classic", "derive", "--sinf2", "/definitely/not/here.sinf2"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn repair_alac_missing_exits_1() {
    let out = run_bin(&["repair-alac", "/definitely/not/here.m4a"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn login_without_password_exits_1_no_hang() {
    // stdin 已置 null：read_line 立即返回 → 空密码 → 报错退出 1（不阻塞）。
    let out = run_bin(&["login", "--email", "test@example.com"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr_str(&out);
    assert!(err.contains("password"), "{err}");
}

#[test]
fn json_flag_accepted_on_error_path() {
    // --json 不改变错误路径：仍是退出码 1，错误走 stderr。
    let out = run_bin(&["--json", "run"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("URL"), "{}", stderr_str(&out));
}

#[test]
fn quiet_suppresses_summary_but_not_errors() {
    // -q：错误仍走 stderr，退出码不变。
    let out = run_bin(&["-q", "run"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr_str(&out).is_empty());
}

#[test]
fn config_run_section_applies_to_quality_validation() {
    // [run] quality 非法 → 配置加载即报错（退出 2），证明配置生效。
    let dir = temp_dir("cfg-quality");
    let path = dir.join("reprise.toml");
    fs::write(&path, "[run]\nquality = \"not-a-quality\"\n").unwrap();
    let out = run_bin(&["--config", path.to_str().unwrap(), "run", "https://example.com/x"]);
    assert_eq!(out.status.code(), Some(2));
}
#[test]
fn device_list_empty_state() {
    let dir = temp_dir("device-list");
    let out = run_bin(&["device", "list", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).expect("valid json");
    assert_eq!(parsed["count"], 0);
}

#[test]
fn device_show_missing_exits_1() {
    let dir = temp_dir("device-show-missing");
    let missing = dir.join("nope");
    let out = run_bin(&["device", "show", "--state", missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("does not exist"), "{}", stderr_str(&out));
}

#[test]
fn device_show_with_device_json() {
    let dir = temp_dir("device-show");
    // 最小 device.json：from_dict 会失败（缺 state）→ warning，但 show 仍成功。
    fs::write(dir.join("device.json"), r#"{"android_id":"x","guid":"y"}"#).unwrap();
    let out = run_bin(&["device", "show", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).expect("valid json");
    assert_eq!(parsed["layout"], "hiro");
    assert!(parsed["warnings"].as_array().map(|w| !w.is_empty()).unwrap_or(false));
}

#[test]
fn device_new_requires_username_exits_2() {
    // device new 已接线：缺 --username 由参数解析拒绝（退出 2），不再是未实现占位。
    let out = run_bin(&["device", "new"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr_str(&out));
    assert!(stderr_str(&out).contains("--username"), "{}", stderr_str(&out));
    assert!(!stderr_str(&out).contains("not implemented yet"), "{}", stderr_str(&out));
}

#[test]
fn device_slots_without_profile_fails_gracefully() {
    // device slots 已接线：无 store profile 时优雅报错（退出 1），而非「尚未实现」。
    let dir = temp_dir("device-slots-noprofile");
    let out = run_bin(&["device", "slots", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = stderr_str(&out);
    assert!(!stderr.contains("not implemented yet"), "{}", stderr);
}

#[test]
fn device_remove_without_yes_exits_1() {
    let dir = temp_dir("device-remove-noyes");
    fs::write(dir.join("device.json"), r#"{"android_id":"x"}"#).unwrap();
    let out = run_bin(&["device", "remove", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr_str(&out).contains("--yes"), "{}", stderr_str(&out));
    // 目录仍在（未移除）。
    assert!(dir.join("device.json").is_file());
}

#[test]
fn device_remove_with_yes_backs_up() {
    let dir = temp_dir("device-remove-yes");
    fs::write(dir.join("device.json"), r#"{"android_id":"x"}"#).unwrap();
    let dir_name = dir.file_name().unwrap().to_string_lossy().to_string();
    let parent = dir.parent().unwrap();
    let out = run_bin(&[
        "device", "remove", "--state", dir.to_str().unwrap(), "--yes",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    // 原目录已移除。
    assert!(!dir.exists());
    // 备份作为同级目录存在：<dir_name>.removed-<stamp>。
    let has_backup = fs::read_dir(parent)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(&format!("{dir_name}.removed-"))
        });
    assert!(has_backup);
}

/// 合法 device.json（能通过 verify_device 的 from_dict + 格式检查）：store profile
/// （PROFILE_STORE = 0xFFFF_FFFF_FFFF_FFFF）、profile_data 60B、secondary 272B、
/// encrypted_seed 32B、extra_data 8B。
fn valid_device_json() -> serde_json::Value {
    serde_json::json!({
        "android_id": "0123456789abcdef",
        "device_id": "11111111-2222-3333-4444-555555555555",
        "store_guid": "abcdef123456",
        "guid": "abcdef123456",
        "storefront": "143441-1,29",
        "local_user_hash": "",
        "routing_info": "",
        "platform_name": "store",
        "user_agent": "",
        "state": {
            "profile": u64::MAX,
            "profile_data": "07".repeat(60),
            "secondary": "00".repeat(272),
            "encrypted_seed": "00".repeat(32),
            "extra_data": "00".repeat(8),
            "option": null
        }
    })
}

#[test]
fn device_verify_valid_exits_0() {
    let dir = temp_dir("device-verify-valid");
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&valid_device_json()).unwrap(),
    )
    .unwrap();
    let out = run_bin(&["device", "verify", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).unwrap();
    assert_eq!(parsed["ok"], true);
}

#[test]
fn device_verify_invalid_exits_1() {
    let dir = temp_dir("device-verify-invalid");
    fs::write(dir.join("random.txt"), b"x").unwrap();
    let out = run_bin(&["device", "verify", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).unwrap();
    assert_eq!(parsed["ok"], false);
}

#[test]
fn device_export_valid_exits_0() {
    let src = temp_dir("device-export-src");
    fs::write(
        src.join("device.json"),
        serde_json::to_vec(&valid_device_json()).unwrap(),
    )
    .unwrap();
    let dest = temp_dir("device-export-dest");
    let out = run_bin(&[
        "device", "export", "--state", src.to_str().unwrap(), "--dest", dest.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    assert!(dest.join("device.json").is_file());
}

#[test]
fn device_import_from_device_json_exits_0() {
    let src = temp_dir("device-import-src");
    fs::write(
        src.join("device.json"),
        serde_json::to_vec(&valid_device_json()).unwrap(),
    )
    .unwrap();
    let target = temp_dir("device-import-target");
    let out = run_bin(&[
        "device", "import", "--source", src.to_str().unwrap(), "--state", target.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    assert!(target.join("device.json").is_file());
}

#[test]
fn doctor_empty_state_exits_0() {
    let dir = temp_dir("doctor-empty");
    let out = run_bin(&["doctor", "--state", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).unwrap();
    assert!(parsed["state"].is_object());
    // 空状态目录 → 未就绪。
    assert_eq!(parsed["state"]["ready"], false);
    assert_eq!(parsed["state"]["device"]["exists"], false);
}

#[test]
fn doctor_net_probes_and_succeeds() {
    let dir = temp_dir("doctor-net");
    let out = run_bin(&["doctor", "--state", dir.to_str().unwrap(), "--net"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr_str(&out));
    let parsed: serde_json::Value = serde_json::from_str(&stdout_str(&out)).unwrap();
    assert!(parsed["state"].is_object());
    // --net 已实现：报告并入 net 探测段。探测结果依网络而定（ok/error 均合法），
    // 只验结构：5 个端点各为对象、含 url/tls 字段。
    let net = &parsed["net"];
    assert!(
        net.is_object(),
        "report should include net section: {}",
        stdout_str(&out)
    );
    for key in ["bag", "gsa_lookup", "amp_web", "play", "fps_cert"] {
        assert!(net[key].is_object(), "net.{key} should be an object");
        assert!(net[key]["url"].is_string(), "net.{key}.url should be a string");
        assert!(net[key]["tls"].is_object(), "net.{key}.tls should be an object");
    }
}
