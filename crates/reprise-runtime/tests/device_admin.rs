//! `device_admin` 集成测试：show_device / list_devices 的目录扫描与脱敏摘要。
//!
//! 全部离线（临时目录 + fixture），不触网络。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use reprise_auth::adi_state::{StateBody, PROFILE_STORE};
use reprise_auth::profile::DeviceProfile;
use reprise_runtime::device_admin::{
    export_device, import_device_dir, list_devices, remove_device, show_device, verify_device,
};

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

// ---------------------------------------------------------------------------
// verify_device
// ---------------------------------------------------------------------------

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// 能通过 verify_device 格式检查的合法 profile：android_id 16 位小写 hex、
/// guid/store_guid 12 位 hex（store-12hex，避开 wrapper-111 的 f4 检查）、device_id UUID36。
fn valid_profile() -> DeviceProfile {
    let mut p = DeviceProfile::new(
        "0123456789abcdef",
        "abcdef123456",
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![7u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    p.store_guid = "abcdef123456".to_owned();
    p.device_id = "11111111-2222-3333-4444-555555555555".to_owned();
    p
}

/// ref_store_adi.pb 加密所用的 hardware_hash（与 phase1.rs 一致：pattern(20, 0x61, 7)）。
fn fixture_hw_hash() -> Vec<u8> {
    (0..20).map(|i| ((0x61 + i as u32 * 7) & 0xFF) as u8).collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn has_error(result: &Value, needle: &str) -> bool {
    result["errors"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e.as_str().unwrap().contains(needle))
}

#[test]
fn verify_device_missing_dir() {
    let result = verify_device("/nonexistent/dir/xyz", None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(&result, "directory"));
}

#[test]
fn verify_device_non_device_dir() {
    let dir = temp_dir("verify-nondevice");
    fs::write(dir.join("random.txt"), b"hello").unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(&result, "no device identity files"));
}

#[test]
fn verify_device_valid_device_json() {
    let dir = temp_dir("verify-valid");
    let profile = valid_profile();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&profile.to_dict()).unwrap(),
    )
    .unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], true, "errors: {}", result["errors"]);
    let checks = result["checks"].as_array().unwrap();
    assert!(checks
        .iter()
        .any(|c| c["name"] == "device.json" && c["ok"] == true));
}

#[test]
fn verify_device_bad_field_formats() {
    let dir = temp_dir("verify-badfmt");
    let mut p = valid_profile();
    p.android_id = "XYZ".to_owned();
    p.store_guid = "short".to_owned();
    p.device_id = "not-a-uuid".to_owned();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&p.to_dict()).unwrap(),
    )
    .unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(&result, "android_id"));
    assert!(has_error(&result, "store_guid"));
    assert!(has_error(&result, "device_id"));
}

#[test]
fn verify_device_reference_identity_with_adi() {
    let dir = temp_dir("verify-refadi");
    let hw = fixture_hw_hash();
    let identity = serde_json::json!({
        "version": 3,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": to_hex(&hw),
        "guid": "abcdef123456",
    });
    fs::write(
        dir.join("identity.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    fs::copy(fixture_path("ref_store_adi.pb"), dir.join("adi.pb")).unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], true, "errors: {}", result["errors"]);
    let checks = result["checks"].as_array().unwrap();
    assert!(checks
        .iter()
        .any(|c| c["name"] == "adi:adi.pb.tag" && c["ok"] == true));
    assert!(checks
        .iter()
        .any(|c| c["name"] == "adi:adi.pb.body" && c["ok"] == true));
}

#[test]
fn verify_device_adi_missing_hardware_hash() {
    let dir = temp_dir("verify-adi-nohw");
    // device.json 的 android_id 为空 → 无法派生 hardware_hash；也无 identity/store-identity。
    let mut p = valid_profile();
    p.android_id = String::new();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&p.to_dict()).unwrap(),
    )
    .unwrap();
    fs::copy(fixture_path("ref_store_adi.pb"), dir.join("adi.pb")).unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(&result, "missing hardware_hash"));
}

#[test]
fn verify_device_truncated_adi() {
    let dir = temp_dir("verify-adi-trunc");
    let hw = fixture_hw_hash();
    let identity = serde_json::json!({
        "version": 3,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": to_hex(&hw),
    });
    fs::write(
        dir.join("identity.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    // 截断的 adi.pb（低于最小长度）→ envelope 检查失败。
    fs::write(dir.join("adi.pb"), vec![0u8; 10]).unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(&result, "adi:adi.pb.envelope"));
}

#[test]
fn verify_device_consistency_mismatch() {
    let dir = temp_dir("verify-consistency");
    let profile = valid_profile();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&profile.to_dict()).unwrap(),
    )
    .unwrap();
    // reference identity 的 device_id/guid 与 device.json 不一致 → 一致性错误。
    let hw = fixture_hw_hash();
    let ident = serde_json::json!({
        "version": 3,
        "device_id": "99999999-4999-4999-4999-999999999999",
        "hardware_hash": to_hex(&hw),
        "guid": "999999999999",
    });
    fs::write(dir.join("identity.json"), serde_json::to_vec(&ident).unwrap()).unwrap();
    let result = verify_device(&dir.to_string_lossy(), None).unwrap();
    assert_eq!(result["ok"], false);
    assert!(has_error(
        &result,
        "consistency.reference_identity"
    ));
}

// ---------------------------------------------------------------------------
// export_device / import_device_dir
// ---------------------------------------------------------------------------

fn write_valid_device_json(dir: &Path) {
    let profile = valid_profile();
    fs::write(
        dir.join("device.json"),
        serde_json::to_vec(&profile.to_dict()).unwrap(),
    )
    .unwrap();
}

#[test]
fn export_device_valid() {
    let src = temp_dir("export-src");
    let dst = temp_dir("export-dst");
    write_valid_device_json(&src);
    fs::write(src.join("store.json"), r#"{"dsid":"1"}"#).unwrap();

    let result = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), false, false).unwrap();
    assert_eq!(result["verified"], true);
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["name"], "device.json");
    assert!(dst.join("device.json").is_file());
    // session 文件默认不导出。
    assert!(!dst.join("store.json").exists());
}

#[test]
fn export_device_include_sessions() {
    let src = temp_dir("export-src-sess");
    let dst = temp_dir("export-dst-sess");
    write_valid_device_json(&src);
    fs::write(src.join("store.json"), r#"{"dsid":"1"}"#).unwrap();

    let result = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), true, false).unwrap();
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(dst.join("store.json").is_file());
}

#[test]
fn export_device_invalid_source_errors() {
    let src = temp_dir("export-invalid");
    fs::write(src.join("random.txt"), b"x").unwrap();
    let dst = temp_dir("export-dst-invalid");
    let err = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), false, false).unwrap_err();
    assert!(
        err.to_string().contains("cannot export invalid device directory"),
        "{err}"
    );
}

#[test]
fn export_device_dest_inside_source_errors() {
    let src = temp_dir("export-inside-src");
    write_valid_device_json(&src);
    let dst = src.join("subdir");
    let err = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), false, false).unwrap_err();
    assert!(
        err.to_string().contains("must not be inside or equal"),
        "{err}"
    );
}

#[test]
fn export_device_dest_not_empty_errors() {
    let src = temp_dir("export-nonempty-src");
    write_valid_device_json(&src);
    let dst = temp_dir("export-nonempty-dst");
    fs::write(dst.join("existing.txt"), b"x").unwrap();
    let err = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), false, false).unwrap_err();
    assert!(err.to_string().contains("not empty"), "{err}");
    // overwrite=true 应成功。
    let result = export_device(&src.to_string_lossy(), &dst.to_string_lossy(), false, true).unwrap();
    assert_eq!(result["verified"], true);
}

#[test]
fn import_device_dir_from_device_json() {
    let src = temp_dir("import-src");
    let dst = temp_dir("import-dst");
    write_valid_device_json(&src);

    let result =
        import_device_dir(&src.to_string_lossy(), &dst.to_string_lossy(), "adi.pb", None, false)
            .unwrap();
    assert_eq!(result["verified"], true, "errors present");
    assert!(dst.join("device.json").is_file());
    // 源不应被修改。
    assert!(src.join("device.json").is_file());
}

#[test]
fn import_device_dir_from_reference() {
    let src = temp_dir("import-ref-src");
    let dst = temp_dir("import-ref-dst");
    let hw = fixture_hw_hash();
    let identity = serde_json::json!({
        "version": 3,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": to_hex(&hw),
        "guid": "abcdef123456",
    });
    fs::write(
        src.join("identity.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    fs::copy(fixture_path("ref_store_adi.pb"), src.join("adi.pb")).unwrap();

    let result = import_device_dir(
        &src.to_string_lossy(),
        &dst.to_string_lossy(),
        "adi.pb",
        Some("143441"),
        false,
    )
    .unwrap();
    assert_eq!(result["verified"], true);
    assert_eq!(result["source_layout"], "reference");
    assert!(dst.join("device.json").is_file());
    assert!(dst.join("store-identity.json").is_file());
}

#[test]
fn import_device_dir_overwrite_guard() {
    let src = temp_dir("import-ow-src");
    let dst = temp_dir("import-ow-dst");
    write_valid_device_json(&src);
    fs::write(dst.join("device.json"), b"{}").unwrap();
    let err =
        import_device_dir(&src.to_string_lossy(), &dst.to_string_lossy(), "adi.pb", None, false)
            .unwrap_err();
    assert!(
        err.to_string().contains("already contains device.json"),
        "{err}"
    );
    // overwrite=true 应成功。
    let result =
        import_device_dir(&src.to_string_lossy(), &dst.to_string_lossy(), "adi.pb", None, true)
            .unwrap();
    assert_eq!(result["verified"], true);
}

#[test]
fn import_device_dir_invalid_source_errors() {
    let src = temp_dir("import-invalid-src");
    fs::write(src.join("random.txt"), b"x").unwrap();
    let dst = temp_dir("import-invalid-dst");
    let err =
        import_device_dir(&src.to_string_lossy(), &dst.to_string_lossy(), "adi.pb", None, false)
            .unwrap_err();
    assert!(
        err.to_string().contains("cannot import state directory"),
        "{err}"
    );
}
