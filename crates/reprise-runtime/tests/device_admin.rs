//! `device_admin` 集成测试：show_device / list_devices 的目录扫描与脱敏摘要。
//!
//! 全部离线（临时目录 + fixture），不触网络。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_runtime::device_admin::{list_devices, remove_device, show_device};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_device_admin_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 与 resilience.rs 同构的合法 store profile fixture。
fn fixture_profile() -> DeviceProfile {
    DeviceProfile::new(
        "android",
        "3b28f739c3319708347dde1836c1ab6eb66a",
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    )
}

fn write_device_json(dir: &Path) {
    let profile = fixture_profile();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec_pretty(&profile.to_dict()).unwrap(),
    )
    .unwrap();
}

#[test]
fn show_device_hiro_layout() {
    let dir = temp_dir("hiro");
    write_device_json(&dir);
    fs::write(dir.join("store.json"), r#"{"dsid":"1"}"#).unwrap();
    fs::write(dir.join("notes.txt"), b"hello").unwrap();

    let summary = show_device(&dir.to_string_lossy()).unwrap();
    assert_eq!(summary["layout"], "hiro");
    assert_eq!(summary["profile_kind"], "store");
    assert_eq!(summary["has_state_body"], true);
    assert_eq!(summary["storefront"], "143441-1,29");

    // 文件清单：device.json(identity-root) + store.json(session) + notes.txt(other)。
    let files = summary["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    let roles: Vec<&str> = files
        .iter()
        .map(|f| f["role"].as_str().unwrap())
        .collect();
    assert!(roles.contains(&"identity-root"));
    assert!(roles.contains(&"session"));
    assert!(roles.contains(&"other"));
    // sha256_prefix 为 8 位 hex。
    let sha = files[0]["sha256_prefix"].as_str().unwrap();
    assert_eq!(sha.len(), 8);

    // guid 为 36 hex（无连字符，非 UUID 格式）→ unknown(len=36)；preview 非空。
    assert_eq!(summary["guids"]["guid_shape"], "unknown(len=36)");
    assert!(!summary["guids"]["guid_preview"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(summary["adi_files"].as_array().unwrap().len(), 0);
    assert_eq!(summary["session_files"].as_array().unwrap(), &vec![Value::String("store.json".into())]);
    assert_eq!(summary["warnings"].as_array().unwrap().len(), 0);
}

#[test]
fn show_device_hybrid_layout_with_adi() {
    let dir = temp_dir("hybrid");
    write_device_json(&dir);
    fs::write(dir.join("adi.pb"), b"fake-adi-bytes").unwrap();
    fs::write(dir.join("adi-abcd1234.pb"), b"more").unwrap();

    let summary = show_device(&dir.to_string_lossy()).unwrap();
    // device.json + adi.pb → hybrid。
    assert_eq!(summary["layout"], "hybrid");
    let adi = summary["adi_files"].as_array().unwrap();
    assert_eq!(adi.len(), 2);
    assert!(adi.iter().any(|v| v == "adi.pb"));
    assert!(adi.iter().any(|v| v == "adi-abcd1234.pb"));
}

#[test]
fn show_device_reference_layout() {
    let dir = temp_dir("reference");
    // 仅 reference identity（version + hardware_hash），无 device.json。
    fs::write(
        dir.join("identity.json"),
        r#"{"version":4,"hardware_hash":"aabbccdd","username":"user@example.com"}"#,
    )
    .unwrap();

    let summary = show_device(&dir.to_string_lossy()).unwrap();
    assert_eq!(summary["layout"], "reference");
    assert_eq!(summary["has_hardware_hash"], true);
    assert_eq!(summary["has_username"], true);
    // identity.json 的 username 不直接暴露 android_id（缺失 → absent）。
    assert_eq!(summary["guids"]["guid_shape"], "absent");
}

#[test]
fn show_device_missing_dir_errors() {
    let dir = temp_dir("missing");
    let missing = dir.join("nope");
    let err = show_device(&missing.to_string_lossy()).unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");
}

#[test]
fn show_device_file_not_dir_errors() {
    let dir = temp_dir("not-dir");
    let file = dir.join("afile");
    fs::write(&file, b"x").unwrap();
    let err = show_device(&file.to_string_lossy()).unwrap_err();
    assert!(err.to_string().contains("not a directory"), "{err}");
}

#[test]
fn show_device_broken_json_warns() {
    let dir = temp_dir("broken");
    fs::write(dir.join("device.json"), b"{invalid json").unwrap();
    let summary = show_device(&dir.to_string_lossy()).unwrap();
    // 非法 JSON → warning，不 panic；layout 仍为 hiro（device.json 存在）。
    assert_eq!(summary["layout"], "hiro");
    assert!(!summary["warnings"].as_array().unwrap().is_empty());
    assert_eq!(summary["has_state_body"], false);
}

#[test]
fn list_devices_scans_and_skips_removed() {
    let root = temp_dir("list-root");
    // 两个设备目录 + 一个 .removed- 备份（跳过）+ 一个非设备目录（跳过）。
    let dev1 = root.join("device-a");
    fs::create_dir_all(&dev1).unwrap();
    write_device_json(&dev1);
    let dev2 = root.join("device-b");
    fs::create_dir_all(&dev2).unwrap();
    write_device_json(&dev2);
    fs::create_dir_all(root.join("device-c.removed-20240101")).unwrap();
    fs::write(root.join("device-c.removed-20240101").join("device.json"), b"{}").unwrap();
    fs::create_dir_all(root.join("not-a-device")).unwrap();
    fs::write(root.join("not-a-device").join("readme.txt"), b"x").unwrap();

    let result = list_devices(&root.to_string_lossy()).unwrap();
    assert_eq!(result["count"], 2);
    let devices = result["devices"].as_array().unwrap();
    let names: Vec<&str> = devices.iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"device-a"));
    assert!(names.contains(&"device-b"));
    assert!(!names.iter().any(|n| n.contains("removed")));
    assert!(!names.iter().any(|n| *n == "not-a-device"));
}

#[test]
fn list_devices_empty_root() {
    let root = temp_dir("empty-root");
    let result = list_devices(&root.to_string_lossy()).unwrap();
    assert_eq!(result["count"], 0);
    assert_eq!(result["devices"].as_array().unwrap().len(), 0);
}

#[test]
fn list_devices_missing_root_ok() {
    let dir = temp_dir("missing-root");
    let missing = dir.join("nope");
    // 不存在的根 → count=0（hiro 行为：不报错）。
    let result = list_devices(&missing.to_string_lossy()).unwrap();
    assert_eq!(result["count"], 0);
}

#[test]
fn list_devices_root_is_device_dir() {
    // 根本身就是设备目录 → 计入（name 为根目录名）。
    let root = temp_dir("root-as-device");
    write_device_json(&root);
    let result = list_devices(&root.to_string_lossy()).unwrap();
    assert_eq!(result["count"], 1);
    let name = result["devices"][0]["name"].as_str().unwrap();
    assert!(!name.is_empty());
}
#[test]
fn remove_requires_yes() {
    let dir = temp_dir("remove-noyes");
    write_device_json(&dir);
    let err = remove_device(&dir.to_string_lossy(), false, 1700000000.0).unwrap_err();
    assert!(err.to_string().contains("--yes"), "{err}");
    // 目录仍在。
    assert!(dir.join("device.json").is_file());
}

#[test]
fn remove_missing_dir_errors() {
    let dir = temp_dir("remove-missing");
    let missing = dir.join("nope");
    let err = remove_device(&missing.to_string_lossy(), true, 1700000000.0).unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");
}

#[test]
fn remove_non_device_dir_errors() {
    let dir = temp_dir("remove-not-device");
    fs::write(dir.join("readme.txt"), b"x").unwrap();
    let err = remove_device(&dir.to_string_lossy(), true, 1700000000.0).unwrap_err();
    assert!(
        err.to_string().contains("without device identity files"),
        "{err}"
    );
}

#[test]
fn remove_backs_up_then_deletes() {
    let root = temp_dir("remove-ok");
    let dev = root.join("mydevice");
    fs::create_dir_all(&dev).unwrap();
    write_device_json(&dev);
    fs::write(dev.join("adi.pb"), b"adi-bytes").unwrap();
    fs::create_dir_all(dev.join("sub")).unwrap();
    fs::write(dev.join("sub").join("nested.json"), b"{}").unwrap();

    let result = remove_device(&dev.to_string_lossy(), true, 1700000000.0).unwrap();
    // 原目录已删除。
    assert!(!dev.exists());
    // 备份存在（mydevice.removed-<stamp>），文件数 = 3（device.json + adi.pb + sub/nested.json）。
    let backup_name = result["backup"].as_str().unwrap();
    assert!(backup_name.contains("mydevice.removed-"), "{backup_name}");
    assert_eq!(result["files_backed_up"], 3);
    let backup = Path::new(backup_name);
    assert!(backup.join("device.json").is_file());
    assert!(backup.join("sub").join("nested.json").is_file());
}

#[test]
fn remove_collision_gets_suffix() {
    let root = temp_dir("remove-collision");
    let dev = root.join("dev2");
    fs::create_dir_all(&dev).unwrap();
    write_device_json(&dev);
    // 预占备份名（同 stamp）→ 应加 -1 后缀。
    fs::create_dir_all(root.join("dev2.removed-1700000000")).unwrap();

    let result = remove_device(&dev.to_string_lossy(), true, 1700000000.0).unwrap();
    let backup_name = result["backup"].as_str().unwrap();
    assert!(backup_name.ends_with("dev2.removed-1700000000-1"), "{backup_name}");
    assert!(!dev.exists());
}
