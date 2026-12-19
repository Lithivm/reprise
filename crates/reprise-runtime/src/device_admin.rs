//! 本地设备身份检查（hiro `device_admin.py` 本地管理子集）。
//!
//! [`show_device`] / [`list_devices`] 扫描状态目录并返回**脱敏**摘要——绝不暴露
//! 秘密明文（guid/store_guid/device_id 只给 shape 与掩码预览，文件只给 sha256 前缀）。
//!
//! 范围说明：ADI envelope 解析（`verify_device` 的 adi.pb 完整性）、远程槽位管理
//! （`slots`/`unbind`）、`export`/`remove`/`import_device_dir` 不在本模块（见 TODO.md）。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use reprise_auth::identity::{DEVICE_ID_LEN, GUID_LEN, STORE_GUID_LEN};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::describe_profile_kind;
use reprise_net::error::{Error, Result};

use crate::session::expanduser;

pub const DEVICE_FILE: &str = "device.json";
pub const IDENTITY_NAME: &str = "identity.json";
pub const STATE_NAME: &str = "adi.pb";
pub const STORE_IDENTITY_FILE: &str = "store-identity.json";
pub const SESSION_FILES: [&str; 2] = ["account.json", "store.json"];
pub const REMOVED_MARKER: &str = ".removed-";

/// `adi.pb` 或 `adi-<8hex>.pb`（hiro `_ADI_FILE_RE`）。
fn is_adi_state_filename(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("adi") else {
        return false;
    };
    if let Some(hexpart) = rest.strip_prefix('-') {
        // -<8hex>.pb
        if hexpart.len() != 11 {
            return false;
        }
        let (hex8, ext) = hexpart.split_at(8);
        if ext != ".pb" {
            return false;
        }
        return hex8.bytes().all(|c| c.is_ascii_hexdigit());
    }
    rest == ".pb"
}

fn is_identity_root_filename(name: &str) -> bool {
    name == DEVICE_FILE
        || name == IDENTITY_NAME
        || name == STORE_IDENTITY_FILE
        || is_adi_state_filename(name)
}

/// 按长度与格式分类 GUID / 设备标识（hiro `classify_guid_shape`）。
fn classify_guid_shape(value: &str) -> String {
    if value.is_empty() {
        return "absent".to_owned();
    }
    if value.len() == GUID_LEN && value.matches('.').count() == 5 {
        return "wrapper-111".to_owned();
    }
    if value.len() == STORE_GUID_LEN && value.bytes().all(|c| c.is_ascii_hexdigit()) {
        return "store-12hex".to_owned();
    }
    if value.len() == DEVICE_ID_LEN && is_uuid36(value) {
        return "device-id-36".to_owned();
    }
    format!("unknown(len={})", value.len())
}

/// 8-4-4-4-12 的十六进制 UUID（hiro `_UUID36_RE`）。
fn is_uuid36(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let lens = [8usize, 4, 4, 4, 12];
    for (part, len) in parts.iter().zip(lens) {
        if part.len() != len || !part.bytes().all(|c| c.is_ascii_hexdigit()) {
            return false;
        }
    }
    true
}

/// 掩码标识符：保留首尾片段（hiro `_mask_identifier`）。标识符均为 ASCII，按字符切片。
fn mask_identifier(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len();
    let s = |from: usize, to: usize| -> String { chars[from..to].iter().collect() };
    if len <= 8 {
        if len > 4 {
            format!("{}...{}", s(0, 2), s(len - 2, len))
        } else {
            "***".to_owned()
        }
    } else if len <= 16 {
        format!("{}...{}", s(0, 4), s(len - 4, len))
    } else {
        format!("{}...{}", s(0, 6), s(len - 4, len))
    }
}

/// 文件内容 sha256 前缀（hiro `_sha256_prefix`）。设备状态文件很小，整体读入。
fn sha256_prefix(path: &Path, length: usize) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let digest = Sha256::digest(&bytes);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Some(hex[..length.min(hex.len())].to_owned())
}

fn file_role(name: &str) -> &'static str {
    if is_identity_root_filename(name) {
        return "identity-root";
    }
    if SESSION_FILES.contains(&name) {
        return "session";
    }
    "other"
}

/// 读 JSON 对象；返回 `(data, error)`（hiro `_read_json_dict`）。
fn read_json_dict(path: &Path) -> (Option<Value>, Option<String>) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());
    match fs::read_to_string(path) {
        Err(e) => (None, Some(format!("cannot read {name}: {e}"))),
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Err(e) => (None, Some(format!("invalid JSON in {name}: {e}"))),
            Ok(v) if v.is_object() => (Some(v), None),
            Ok(_) => (None, Some(format!("{name} must contain a JSON object"))),
        },
    }
}

/// 目录下的 ADI 状态文件（按名排序，hiro `_find_adi_files`）。
fn find_adi_files(directory: &Path) -> Vec<PathBuf> {
    let rd = match fs::read_dir(directory) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path().is_file() && is_adi_state_filename(&e.file_name().to_string_lossy())
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

/// reference 身份字典：含 `version` 或 `hardware_hash`（hiro `_is_reference_identity_dict`）。
fn is_reference_identity_dict(data: &Value) -> bool {
    data.get("version").is_some() || data.get("hardware_hash").is_some()
}

/// 目录是否含设备身份或 ADI 状态文件（hiro `is_device_directory`）。
pub fn is_device_directory(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    if path.join(DEVICE_FILE).is_file()
        || path.join(IDENTITY_NAME).is_file()
        || path.join(STORE_IDENTITY_FILE).is_file()
    {
        return true;
    }
    !find_adi_files(path).is_empty()
}

/// 检测目录布局：`hiro` / `reference` / `hybrid` / `unknown`
/// （hiro `detect_directory_layout`）。
pub fn detect_directory_layout(directory: &Path) -> &'static str {
    let has_device = directory.join(DEVICE_FILE).is_file();
    let has_adi = !find_adi_files(directory).is_empty();
    let mut has_ref_identity = false;
    let ident_path = directory.join(IDENTITY_NAME);
    if ident_path.is_file() {
        let (data, err) = read_json_dict(&ident_path);
        if err.is_none() {
            if let Some(data) = data {
                has_ref_identity = is_reference_identity_dict(&data);
            }
        }
    }
    if has_device && (has_adi || has_ref_identity) {
        return "hybrid";
    }
    if has_device {
        return "hiro";
    }
    if has_adi || has_ref_identity {
        return "reference";
    }
    if ident_path.is_file() || directory.join(STORE_IDENTITY_FILE).is_file() {
        return "hiro";
    }
    "unknown"
}

/// 设备状态目录的脱敏摘要（hiro `show_device`）。
pub fn show_device(device_dir: &str) -> Result<Value> {
    let target = expanduser(device_dir);
    if !target.exists() {
        return Err(Error::new(format!(
            "device directory does not exist: {device_dir}"
        )));
    }
    if !target.is_dir() {
        return Err(Error::new(format!(
            "device path is not a directory: {device_dir}"
        )));
    }

    let layout = detect_directory_layout(&target);
    let mut files_info: Vec<Value> = Vec::new();
    let mut adi_files: Vec<String> = Vec::new();
    let mut session_files: Vec<String> = Vec::new();

    let mut entries: Vec<_> = fs::read_dir(&target)
        .map_err(|e| Error::new(format!("read {}: {e}", target.display())))?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in &entries {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let role = file_role(&name);
        if is_adi_state_filename(&name) {
            adi_files.push(name.clone());
        }
        if SESSION_FILES.contains(&name.as_str()) {
            session_files.push(name.clone());
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let sha = sha256_prefix(&path, 8).unwrap_or_default();
        files_info.push(json!({
            "name": name,
            "size": size,
            "sha256_prefix": sha,
            "role": role,
        }));
    }

    let mut android_id = String::new();
    let mut guid = String::new();
    let mut store_guid = String::new();
    let mut device_id = String::new();
    let mut storefront = String::new();
    let mut platform = String::new();
    let mut profile_kind = "unknown".to_owned();
    let mut has_state_body = false;
    let mut has_hardware_hash = false;
    let mut has_username = false;
    let mut parse_warnings: Vec<String> = Vec::new();

    // device.json
    let device_path = target.join(DEVICE_FILE);
    if device_path.is_file() {
        let (dev_data, err) = read_json_dict(&device_path);
        if let Some(err) = err {
            parse_warnings.push(err);
        } else if let Some(dev_data) = dev_data {
            android_id = str_field(&dev_data, "android_id");
            guid = str_field(&dev_data, "guid");
            store_guid = str_field(&dev_data, "store_guid");
            device_id = str_field(&dev_data, "device_id");
            storefront = str_field(&dev_data, "storefront");
            platform = str_field(&dev_data, "platform_name");
            match DeviceProfile::from_dict(&dev_data) {
                Ok(profile) => {
                    has_state_body = true;
                    profile_kind = describe_profile_kind(&profile);
                }
                Err(e) => parse_warnings.push(format!("device.json profile invalid: {e}")),
            }
        }
    }

    // identity.json
    let ident_path = target.join(IDENTITY_NAME);
    if ident_path.is_file() {
        let (ident_data, err) = read_json_dict(&ident_path);
        if let Some(err) = err {
            parse_warnings.push(err);
        } else if let Some(ident_data) = ident_data {
            if truthy(&ident_data, "hardware_hash") {
                has_hardware_hash = true;
            }
            if truthy(&ident_data, "username") {
                has_username = true;
            }
            if android_id.is_empty() {
                android_id = str_field(&ident_data, "android_id");
            }
            if device_id.is_empty() {
                device_id = str_field(&ident_data, "device_id");
            }
            if platform.is_empty() {
                platform = str_field(&ident_data, "platform");
            }
            let raw_guid = str_field(&ident_data, "guid");
            if !raw_guid.is_empty() {
                if guid.is_empty() {
                    guid = raw_guid.clone();
                }
                if store_guid.is_empty() && raw_guid.len() == STORE_GUID_LEN {
                    store_guid = raw_guid.to_uppercase();
                }
            }
        }
    }

    // store-identity.json
    let store_ident_path = target.join(STORE_IDENTITY_FILE);
    if store_ident_path.is_file() {
        let (si_data, err) = read_json_dict(&store_ident_path);
        if let Some(err) = err {
            parse_warnings.push(err);
        } else if let Some(si_data) = si_data {
            if truthy(&si_data, "hardware_hash") {
                has_hardware_hash = true;
            }
            if store_guid.is_empty() {
                let g = str_field(&si_data, "guid");
                if !g.is_empty() {
                    store_guid = g.to_uppercase();
                }
            }
            if device_id.is_empty() {
                device_id = str_field(&si_data, "device_id");
            }
        }
    }

    if store_guid.is_empty()
        && guid.len() == STORE_GUID_LEN
        && guid.bytes().all(|c| c.is_ascii_hexdigit())
    {
        store_guid = guid.to_uppercase();
    }

    Ok(json!({
        "state_dir": target.display().to_string(),
        "layout": layout,
        "platform": platform,
        "profile_kind": profile_kind,
        "storefront": storefront,
        "android_id": android_id,
        "guids": {
            "guid_shape": classify_guid_shape(&guid),
            "guid_length": guid.len(),
            "guid_preview": mask_identifier(&guid),
            "store_guid_shape": classify_guid_shape(&store_guid),
            "store_guid_preview": mask_identifier(&store_guid),
            "device_id_shape": classify_guid_shape(&device_id),
            "device_id_preview": mask_identifier(&device_id),
        },
        "has_state_body": has_state_body,
        "has_hardware_hash": has_hardware_hash,
        "has_username": has_username,
        "adi_files": adi_files,
        "session_files": session_files,
        "files": files_info,
        "warnings": parse_warnings,
    }))
}

/// 扫描状态根下的设备目录（跳过 `.removed-*` 备份，hiro `list_devices`）。
pub fn list_devices(state_root: &str) -> Result<Value> {
    let root = expanduser(state_root);
    if !root.exists() {
        return Ok(json!({
            "state_root": root.display().to_string(),
            "count": 0,
            "devices": [],
        }));
    }
    if !root.is_dir() {
        return Err(Error::new(format!(
            "state root is not a directory: {state_root}"
        )));
    }

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    if is_device_directory(&root) {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_owned());
        candidates.push((name, root.clone()));
    }
    let mut entries: Vec<_> = fs::read_dir(&root)
        .map_err(|e| Error::new(format!("read {}: {e}", root.display())))?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in &entries {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.contains(REMOVED_MARKER) {
            continue;
        }
        if is_device_directory(&path) {
            candidates.push((name, path));
        }
    }

    let mut devices: Vec<Value> = Vec::new();
    for (name, path) in candidates {
        let summary = show_device(&path.to_string_lossy())?;
        let guids = summary.get("guids").cloned().unwrap_or_else(|| json!({}));
        let has_adi = summary
            .get("adi_files")
            .and_then(Value::as_array)
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        let files_count = summary
            .get("files")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        devices.push(json!({
            "name": name,
            "path": path.display().to_string(),
            "layout": summary.get("layout"),
            "platform": summary.get("platform"),
            "profile_kind": summary.get("profile_kind"),
            "storefront": summary.get("storefront"),
            "android_id": summary.get("android_id"),
            "guid_shape": guids.get("guid_shape"),
            "store_guid_shape": guids.get("store_guid_shape"),
            "device_id_shape": guids.get("device_id_shape"),
            "has_adi_pb": has_adi,
            "files_count": files_count,
        }));
    }
    Ok(json!({
        "state_root": root.display().to_string(),
        "count": devices.len(),
        "devices": devices,
    }))
}

/// 取字符串字段（缺失/非字符串 → 空串）。
fn str_field(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// 字段存在且非空（字符串非空 / 非 null），近似 Python 真值（hiro 的 truthiness 检查）。
fn truthy(data: &Value, key: &str) -> bool {
    match data.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(_) => true,
    }
}

/// 递归统计目录下的文件数（hiro `rglob("*")` 文件计数）。
fn count_files(dir: &Path) -> usize {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return 0,
    };
    let mut count = 0usize;
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_dir() {
            count += count_files(&path);
        } else {
            count += 1;
        }
    }
    count
}

/// 递归复制目录树（hiro `shutil.copytree`）。
fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)
        .map_err(|e| Error::new(format!("create {}: {e}", dst.display())))?;
    let rd = fs::read_dir(src)
        .map_err(|e| Error::new(format!("read {}: {e}", src.display())))?;
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            fs::copy(&path, &target)
                .map_err(|e| Error::new(format!("copy {}: {e}", path.display())))?;
        }
    }
    Ok(())
}

/// 移除设备目录：先备份到 `<name>.removed-<stamp>`，校验文件数一致后删除原目录。
/// 需 `yes` 确认（hiro `remove_device`）。
///
/// 与 hiro 差异：备份时间戳用 unix 秒（hiro 用 `%Y%m%d_%H%M%S` 可读格式）；
/// 二者都是唯一标记，`list_devices` 按 `.removed-` 前缀跳过，不影响行为。
pub fn remove_device(device_dir: &str, yes: bool, now_unix: f64) -> Result<Value> {
    if !yes {
        return Err(Error::new(
            "removing a device directory requires --yes confirmation",
        ));
    }
    let target = expanduser(device_dir);
    if !target.exists() {
        return Err(Error::new(format!(
            "device directory does not exist: {device_dir}"
        )));
    }
    if !target.is_dir() {
        return Err(Error::new(format!(
            "device path is not a directory: {device_dir}"
        )));
    }
    if !is_device_directory(&target) {
        return Err(Error::new(format!(
            "refusing to remove directory without device identity files: {device_dir}"
        )));
    }

    let stamp = now_unix as i64;
    let parent = target
        .parent()
        .ok_or_else(|| Error::new("device directory has no parent"))?;
    let name = target
        .file_name()
        .ok_or_else(|| Error::new("device directory has no name"))?;
    let name = name.to_string_lossy();
    let mut backup = parent.join(format!("{name}{REMOVED_MARKER}{stamp}"));
    let mut suffix = 1u32;
    while backup.exists() {
        backup = parent.join(format!("{name}{REMOVED_MARKER}{stamp}-{suffix}"));
        suffix += 1;
    }

    copy_tree(&target, &backup)?;
    let src_count = count_files(&target);
    let backup_count = count_files(&backup);
    if backup_count != src_count {
        return Err(Error::new(
            "backup verification failed: file count mismatch before deletion",
        ));
    }
    fs::remove_dir_all(&target)
        .map_err(|e| Error::new(format!("remove {}: {e}", target.display())))?;

    Ok(json!({
        "removed": device_dir,
        "backup": backup.display().to_string(),
        "files_backed_up": backup_count,
    }))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adi_filename_matching() {
        assert!(is_adi_state_filename("adi.pb"));
        assert!(is_adi_state_filename("adi-abcd1234.pb"));
        assert!(is_adi_state_filename("adi-ABCD1234.pb"));
        assert!(is_adi_state_filename("adi-00000000.pb"));
        assert!(!is_adi_state_filename("adi.pb.bak"));
        assert!(!is_adi_state_filename("adi-abc.pb"));
        assert!(!is_adi_state_filename("adi-abcd12345.pb"));
        assert!(!is_adi_state_filename("adi-.pb"));
        assert!(!is_adi_state_filename("device.json"));
        assert!(!is_adi_state_filename("adi.pbx"));
    }

    #[test]
    fn guid_shape_classification() {
        assert_eq!(classify_guid_shape(""), "absent");
        // 111 字符、5 个点 → wrapper-111（36+14*5=106，+5 点=111）。
        let guid = format!(
            "{}.{}.{}.{}.{}.{}",
            "a".repeat(36),
            "b".repeat(14),
            "c".repeat(14),
            "d".repeat(14),
            "e".repeat(14),
            "f".repeat(14)
        );
        assert_eq!(guid.len(), 111);
        assert_eq!(classify_guid_shape(&guid), "wrapper-111");
        assert_eq!(classify_guid_shape("abcdef123456"), "store-12hex");
        assert_eq!(classify_guid_shape("ABCDEF123456"), "store-12hex");
        assert_eq!(
            classify_guid_shape("12345678-1234-1234-1234-123456789abc"),
            "device-id-36"
        );
        assert_eq!(classify_guid_shape("short"), "unknown(len=5)");
        // 12 位但非 hex → unknown。
        assert_eq!(classify_guid_shape("ghijkl123456"), "unknown(len=12)");
    }

    #[test]
    fn mask_identifier_edges() {
        assert_eq!(mask_identifier(""), "");
        assert_eq!(mask_identifier("abc"), "***");
        assert_eq!(mask_identifier("abcd"), "***");
        assert_eq!(mask_identifier("abcde"), "ab...de");
        assert_eq!(mask_identifier("abcdefgh"), "ab...gh");
        assert_eq!(mask_identifier("abcdefghijk"), "abcd...hijk");
        assert_eq!(mask_identifier("abcdefghijklmnopq"), "abcdef...nopq");
    }

    #[test]
    fn uuid36_validation() {
        assert!(is_uuid36("12345678-1234-1234-1234-123456789abc"));
        assert!(!is_uuid36("12345678-1234-1234-1234-123456789ab"));
        assert!(!is_uuid36("12345678-1234-1234-1234-123456789abcd"));
        assert!(!is_uuid36("12345678123412341234123456789012"));
    }

    #[test]
    fn file_role_classification() {
        assert_eq!(file_role("device.json"), "identity-root");
        assert_eq!(file_role("identity.json"), "identity-root");
        assert_eq!(file_role("store-identity.json"), "identity-root");
        assert_eq!(file_role("adi.pb"), "identity-root");
        assert_eq!(file_role("adi-abcd1234.pb"), "identity-root");
        assert_eq!(file_role("store.json"), "session");
        assert_eq!(file_role("account.json"), "session");
        assert_eq!(file_role("random.txt"), "other");
    }
}
