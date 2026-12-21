//! 本地设备身份检查（hiro `device_admin.py` 本地管理子集）。
//!
//! [`show_device`] / [`list_devices`] 扫描状态目录并返回**脱敏**摘要——绝不暴露
//! 秘密明文（guid/store_guid/device_id 只给 shape 与掩码预览，文件只给 sha256 前缀）。
//! [`verify_device`] 校验目录完整性（ADI envelope/tag/解密 + device.json 与身份一致性，
//! 全离线）；[`remove_device`] 备份后移除。
//!
//! 范围说明：远程槽位管理（`slots`/`unbind`）、`export`/`import_device_dir` 的打包
//! 细节、`new`（需网络供应）不在本模块（见 TODO.md）。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use reprise_auth::identity::{
    android_id_from_username, device_id_from_android_id, f4_from_android_id,
    hardware_hash_from_android_id, DEVICE_ID_LEN, GUID_LEN, STORE_GUID_LEN,
};
use reprise_auth::profile::DeviceProfile;
use reprise_auth::state_file::parse_state_file;
use reprise_auth::store::{describe_profile_kind, DEFAULT_STOREFRONT};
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
pub fn classify_guid_shape(value: &str) -> String {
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
pub fn mask_identifier(value: &str) -> String {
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
/// 记录一项检查（hiro `verify_device` 的 `record`）；失败时追加到 errors。
fn record(checks: &mut Vec<Value>, errors: &mut Vec<String>, name: &str, ok: bool, detail: String) {
    checks.push(json!({ "name": name, "ok": ok, "detail": detail }));
    if !ok {
        errors.push(format!("{name}: {detail}"));
    }
}

/// 定长 hex 校验（hiro `_HEX16_LOWER_RE`/`_HEX12_RE`/`_HEX40_RE`）。
fn is_hex_n(value: &str, n: usize, lowercase: bool) -> bool {
    if value.len() != n {
        return false;
    }
    value.bytes().all(|c| {
        if lowercase {
            c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
        } else {
            c.is_ascii_hexdigit()
        }
    })
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    let b = value.as_bytes();
    for pair in b.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// 暂存 identity.json + adi 文件并走 [`crate::port::import_state_directory`] 验证 tag/解密
/// （hiro `_authenticate_adi_via_port`）。ADI 密钥由 hardware_hash + envelope prefix + 文件名
/// profile hash 派生，与 guid/device_id 无关；后两者仅用于构造返回的 DeviceProfile。
fn stage_and_verify_adi(
    adi_path: &Path,
    hardware_hash: &[u8],
    device_id: &str,
    guid: Option<&str>,
) -> Result<DeviceProfile> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = std::env::temp_dir().join(format!(
        "reprise-adi-verify-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&staging).map_err(|e| Error::new(format!("stage dir: {e}")))?;
    let result = (|| -> Result<DeviceProfile> {
        let effective_dev = if is_uuid36(device_id) {
            device_id.to_owned()
        } else {
            "00000000-0000-0000-0000-000000000000".to_owned()
        };
        let mut identity = json!({
            "version": 1,
            "device_id": effective_dev,
            "hardware_hash": hex_encode(hardware_hash),
        });
        if let Some(g) = guid {
            if is_hex_n(g, 12, false) {
                identity["guid"] = json!(g.to_uppercase());
            }
        }
        fs::write(
            staging.join(IDENTITY_NAME),
            serde_json::to_vec(&identity).map_err(|e| Error::new(format!("stage identity: {e}")))?,
        )
        .map_err(|e| Error::new(format!("write staged identity: {e}")))?;
        let adi_name = adi_path.file_name().unwrap_or_default();
        fs::copy(adi_path, staging.join(adi_name))
            .map_err(|e| Error::new(format!("copy adi: {e}")))?;
        crate::port::import_state_directory(
            &staging.to_string_lossy(),
            &adi_name.to_string_lossy(),
            DEFAULT_STOREFRONT,
        )
        .map(|(profile, _)| profile)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

/// 校验设备目录完整性（hiro `verify_device`）：device.json / identity.json /
/// store-identity.json 字段格式 + 跨文件一致性 + adi*.pb envelope/tag/解密。
/// 全离线（ADI 验证复用 [`crate::port::import_state_directory`]，无网络）。
pub fn verify_device(device_dir: &str, adi_name: Option<&str>) -> Result<Value> {
    let target = expanduser(device_dir);
    let mut checks: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let warnings: Vec<Value> = Vec::new();

    if !target.exists() || !target.is_dir() {
        record(
            &mut checks,
            &mut errors,
            "directory",
            false,
            format!("not an existing directory: {device_dir}"),
        );
        return Ok(verify_payload(false, &target, "unknown", checks, errors, warnings));
    }
    let layout = detect_directory_layout(&target);
    if !is_device_directory(&target) {
        record(
            &mut checks,
            &mut errors,
            "directory",
            false,
            "no device identity files found".to_owned(),
        );
        return Ok(verify_payload(false, &target, layout, checks, errors, warnings));
    }

    // 1. device.json
    let mut profile: Option<DeviceProfile> = None;
    let device_path = target.join(DEVICE_FILE);
    if device_path.is_file() {
        let (dev_data, err) = read_json_dict(&device_path);
        match dev_data {
            Some(dev_data) => match DeviceProfile::from_dict(&dev_data) {
                Ok(p) => {
                    record(
                        &mut checks,
                        &mut errors,
                        "device.json",
                        true,
                        format!(
                            "valid {} profile (platform={})",
                            describe_profile_kind(&p),
                            p.platform_name
                        ),
                    );
                    profile = Some(p);
                }
                Err(e) => record(
                    &mut checks,
                    &mut errors,
                    "device.json",
                    false,
                    format!("invalid DeviceProfile/StateBody: {e}"),
                ),
            },
            None => record(
                &mut checks,
                &mut errors,
                "device.json",
                false,
                err.unwrap_or_else(|| "unreadable".to_owned()),
            ),
        }
    }
    if let Some(p) = profile.as_ref() {
        if !p.android_id.is_empty() && !is_hex_n(&p.android_id, 16, true) {
            record(
                &mut checks,
                &mut errors,
                "device.android_id",
                false,
                "android_id must be 16 lowercase hex characters".to_owned(),
            );
        }
        if !p.store_guid.is_empty() && !is_hex_n(&p.store_guid, 12, false) {
            record(
                &mut checks,
                &mut errors,
                "device.store_guid",
                false,
                "store_guid must be 12 hex characters".to_owned(),
            );
        }
        if !p.device_id.is_empty() && !is_uuid36(&p.device_id) {
            record(
                &mut checks,
                &mut errors,
                "device.device_id",
                false,
                "device_id must be a 36-character UUID".to_owned(),
            );
        }
        if !p.android_id.is_empty() && classify_guid_shape(&p.guid) == "wrapper-111" {
            let seg4 = p.guid.split('.').nth(3).unwrap_or("");
            if seg4 != f4_from_android_id(&p.android_id) {
                record(
                    &mut checks,
                    &mut errors,
                    "device.guid_f4",
                    false,
                    "wrapper GUID segment 4 does not match android_id".to_owned(),
                );
            }
        }
    }

    // 2. identity.json（reference 或 hiro 两种 schema）
    let mut ref_identity: Option<reprise_auth::state_import::StoreIdentity> = None;
    let mut hiro_identity: Option<Value> = None;
    let mut hardware_hash_bytes: Option<Vec<u8>> = None;
    let mut hardware_hash_source = String::new();
    let ident_path = target.join(IDENTITY_NAME);
    if ident_path.is_file() {
        let (data, err) = read_json_dict(&ident_path);
        match data {
            Some(data) => {
                if is_reference_identity_dict(&data) {
                    match reprise_auth::state_import::parse_store_identity(&data) {
                        Ok(ri) => {
                            record(
                                &mut checks,
                                &mut errors,
                                "identity.json",
                                true,
                                format!("valid reference identity (version={})", ri.version),
                            );
                            hardware_hash_bytes = Some(ri.hardware_hash.clone());
                            hardware_hash_source = IDENTITY_NAME.to_owned();
                            ref_identity = Some(ri);
                        }
                        Err(e) => record(
                            &mut checks,
                            &mut errors,
                            "identity.json",
                            false,
                            format!("invalid reference identity: {e}"),
                        ),
                    }
                } else if data.get("username").is_some() || data.get("android_id").is_some() {
                    let mut sub_errors: Vec<String> = Vec::new();
                    let aid = data.get("android_id").and_then(|v| v.as_str());
                    let iguid = data.get("guid").and_then(|v| v.as_str());
                    let idev = data.get("device_id").and_then(|v| v.as_str());
                    let uname = data.get("username").and_then(|v| v.as_str());
                    match aid {
                        Some(a) if is_hex_n(a, 16, true) => {}
                        _ => sub_errors
                            .push("android_id must be 16 lowercase hex characters".to_owned()),
                    }
                    match iguid {
                        Some(g)
                            if classify_guid_shape(g) == "wrapper-111"
                                || classify_guid_shape(g) == "store-12hex" => {}
                        _ => sub_errors.push("guid has unexpected shape".to_owned()),
                    }
                    if let Some(d) = idev {
                        if !is_uuid36(d) {
                            sub_errors.push("device_id must be a 36-character UUID".to_owned());
                        }
                    }
                    if let Some(a) = aid {
                        if is_hex_n(a, 16, true) {
                            if let Some(u) = uname {
                                if !u.is_empty()
                                    && android_id_from_username(u).ok().as_deref() != Some(a)
                                {
                                    sub_errors.push("username does not derive android_id".to_owned());
                                }
                            }
                            if let Some(d) = idev {
                                if !d.is_empty()
                                    && d.to_lowercase() != device_id_from_android_id(a).to_lowercase()
                                {
                                    sub_errors
                                        .push("device_id does not match android_id derivation".to_owned());
                                }
                            }
                            if let Some(g) = iguid {
                                if classify_guid_shape(g) == "wrapper-111" {
                                    let seg4 = g.split('.').nth(3).unwrap_or("");
                                    if seg4 != f4_from_android_id(a) {
                                        sub_errors
                                            .push("wrapper guid f4 does not match android_id".to_owned());
                                    }
                                }
                            }
                        }
                    }
                    if sub_errors.is_empty() {
                        record(
                            &mut checks,
                            &mut errors,
                            "identity.json",
                            true,
                            "valid Hiro identity".to_owned(),
                        );
                        hiro_identity = Some(data);
                    } else {
                        record(
                            &mut checks,
                            &mut errors,
                            "identity.json",
                            false,
                            sub_errors.join("; "),
                        );
                    }
                } else {
                    record(
                        &mut checks,
                        &mut errors,
                        "identity.json",
                        false,
                        "unrecognized identity.json schema".to_owned(),
                    );
                }
            }
            None => record(
                &mut checks,
                &mut errors,
                "identity.json",
                false,
                err.unwrap_or_else(|| "unreadable".to_owned()),
            ),
        }
    }

    // 3. store-identity.json
    let mut store_identity_data: Option<Value> = None;
    let si_path = target.join(STORE_IDENTITY_FILE);
    if si_path.is_file() {
        let (data, err) = read_json_dict(&si_path);
        match data {
            Some(data) => {
                store_identity_data = Some(data.clone());
                let mut si_errors: Vec<String> = Vec::new();
                let sguid = data.get("guid").and_then(|v| v.as_str());
                let sdev = data.get("device_id").and_then(|v| v.as_str());
                let shw = data.get("hardware_hash").and_then(|v| v.as_str());
                match sguid {
                    Some(g) if is_hex_n(g, 12, false) => {}
                    _ => si_errors.push("guid must be 12 hex characters".to_owned()),
                }
                match sdev {
                    Some(d) if is_uuid36(d) => {}
                    _ => si_errors.push("device_id must be a 36-character UUID".to_owned()),
                }
                match shw {
                    Some(h) if is_hex_n(h, 40, false) => {
                        if hardware_hash_bytes.is_none() {
                            hardware_hash_bytes = hex_decode(h);
                            hardware_hash_source = STORE_IDENTITY_FILE.to_owned();
                        }
                    }
                    _ => si_errors
                        .push("hardware_hash must be 20 bytes (40 hex characters)".to_owned()),
                }
                if si_errors.is_empty() {
                    record(
                        &mut checks,
                        &mut errors,
                        "store-identity.json",
                        true,
                        "valid store-identity metadata".to_owned(),
                    );
                } else {
                    record(
                        &mut checks,
                        &mut errors,
                        "store-identity.json",
                        false,
                        si_errors.join("; "),
                    );
                }
            }
            None => record(
                &mut checks,
                &mut errors,
                "store-identity.json",
                false,
                err.unwrap_or_else(|| "unreadable".to_owned()),
            ),
        }
    }

    // 4. 跨文件一致性
    if let (Some(p), Some(hi)) = (profile.as_ref(), hiro_identity.as_ref()) {
        let mut mismatches: Vec<String> = Vec::new();
        if let Some(a) = hi.get("android_id").and_then(|v| v.as_str()) {
            if !a.is_empty() && p.android_id != a {
                mismatches.push("android_id mismatch".to_owned());
            }
        }
        if let Some(g) = hi.get("guid").and_then(|v| v.as_str()) {
            if !g.is_empty() && p.guid != g {
                mismatches.push("guid mismatch".to_owned());
            }
        }
        if let Some(d) = hi.get("device_id").and_then(|v| v.as_str()) {
            if !p.device_id.is_empty()
                && !d.is_empty()
                && p.device_id.to_lowercase() != d.to_lowercase()
            {
                mismatches.push("device_id mismatch".to_owned());
            }
        }
        record(
            &mut checks,
            &mut errors,
            "consistency.hiro_identity",
            mismatches.is_empty(),
            if mismatches.is_empty() {
                "matches device.json".to_owned()
            } else {
                mismatches.join("; ")
            },
        );
    }
    if let (Some(p), Some(ri)) = (profile.as_ref(), ref_identity.as_ref()) {
        let mut mismatches: Vec<String> = Vec::new();
        if !p.device_id.is_empty() && p.device_id.to_lowercase() != ri.device_id.to_lowercase() {
            mismatches.push("device_id mismatch".to_owned());
        }
        if p.store_guid.to_uppercase() != ri.guid.to_uppercase() {
            mismatches.push("store_guid mismatch".to_owned());
        }
        record(
            &mut checks,
            &mut errors,
            "consistency.reference_identity",
            mismatches.is_empty(),
            if mismatches.is_empty() {
                "matches device.json".to_owned()
            } else {
                mismatches.join("; ")
            },
        );
    }
    if let (Some(p), Some(si)) = (profile.as_ref(), store_identity_data.as_ref()) {
        let mut mismatches: Vec<String> = Vec::new();
        if let Some(d) = si.get("device_id").and_then(|v| v.as_str()) {
            if !p.device_id.is_empty() && p.device_id.to_lowercase() != d.to_lowercase() {
                mismatches.push("device_id mismatch".to_owned());
            }
        }
        if let Some(g) = si.get("guid").and_then(|v| v.as_str()) {
            if p.store_guid.to_uppercase() != g.to_uppercase() {
                mismatches.push("store_guid mismatch".to_owned());
            }
        }
        record(
            &mut checks,
            &mut errors,
            "consistency.store_identity",
            mismatches.is_empty(),
            if mismatches.is_empty() {
                "matches device.json".to_owned()
            } else {
                mismatches.join("; ")
            },
        );
    }

    // 5. adi.pb / adi-XXXXXXXX.pb envelope + tag/解密 + state body
    let adi_paths: Vec<PathBuf> = match adi_name {
        Some(n) => {
            let p = target.join(n);
            if !p.is_file() {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("adi:{n}"),
                    false,
                    "specified ADI state file not found".to_owned(),
                );
                Vec::new()
            } else {
                vec![p]
            }
        }
        None => find_adi_files(&target),
    };
    for adi_path in &adi_paths {
        let fname = adi_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let prefix = format!("adi:{fname}");
        if !is_adi_state_filename(&fname) {
            record(
                &mut checks,
                &mut errors,
                &format!("{prefix}.name"),
                false,
                "invalid ADI state-file name".to_owned(),
            );
            continue;
        }
        let raw = match fs::read(adi_path) {
            Ok(b) => b,
            Err(e) => {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.read"),
                    false,
                    e.to_string(),
                );
                continue;
            }
        };
        let env = match parse_state_file(&raw) {
            Ok(env) => {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.envelope"),
                    true,
                    format!(
                        "version={}, prefix={}B, ciphertext={}B, total={}B",
                        env.version,
                        env.prefix.len(),
                        env.ciphertext.len(),
                        raw.len()
                    ),
                );
                env
            }
            Err(e) => {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.envelope"),
                    false,
                    e.to_string(),
                );
                continue;
            }
        };
        let _ = env;

        // hardware_hash 候选：identity.json / store-identity.json / 由 android_id 派生。
        let (hw_candidate, hw_src) = if let Some(hw) = hardware_hash_bytes.clone() {
            (Some(hw), hardware_hash_source.clone())
        } else if let Some(p) = profile.as_ref() {
            if !p.android_id.is_empty() {
                match hardware_hash_from_android_id(&p.android_id) {
                    Ok(hw) => (Some(hw.to_vec()), "derived(android_id)".to_owned()),
                    Err(_) => (None, String::new()),
                }
            } else {
                (None, String::new())
            }
        } else if let Some(hi) = hiro_identity.as_ref() {
            match hi.get("android_id").and_then(|v| v.as_str()) {
                Some(a) if is_hex_n(a, 16, true) => {
                    match hardware_hash_from_android_id(a) {
                        Ok(hw) => (Some(hw.to_vec()), "derived(identity.android_id)".to_owned()),
                        Err(_) => (None, String::new()),
                    }
                }
                _ => (None, String::new()),
            }
        } else {
            (None, String::new())
        };
        let hw = match hw_candidate {
            Some(hw) => hw,
            None => {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.tag"),
                    false,
                    "missing hardware_hash (identity.json/store-identity.json) to authenticate adi state file".to_owned(),
                );
                continue;
            }
        };

        let dev_id_hint = store_identity_data
            .as_ref()
            .and_then(|s| s.get("device_id").and_then(|v| v.as_str()))
            .map(|s| s.to_owned())
            .or_else(|| profile.as_ref().map(|p| p.device_id.clone()))
            .unwrap_or_default();
        let guid_hint = store_identity_data
            .as_ref()
            .and_then(|s| s.get("guid").and_then(|v| v.as_str()))
            .map(|s| s.to_owned())
            .or_else(|| {
                profile.as_ref().and_then(|p| {
                    if p.store_guid.is_empty() {
                        None
                    } else {
                        Some(p.store_guid.clone())
                    }
                })
            });

        match stage_and_verify_adi(adi_path, &hw, &dev_id_hint, guid_hint.as_deref()) {
            Ok(decoded) => {
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.tag"),
                    true,
                    format!("tag verified (key source={hw_src})"),
                );
                record(
                    &mut checks,
                    &mut errors,
                    &format!("{prefix}.body"),
                    true,
                    format!(
                        "decoded {} state body (secondary={}B)",
                        describe_profile_kind(&decoded),
                        decoded.state.secondary.len()
                    ),
                );
                if let Some(p) = profile.as_ref() {
                    let same = p.state == decoded.state;
                    record(
                        &mut checks,
                        &mut errors,
                        &format!("{prefix}.consistency"),
                        same,
                        if same {
                            "state body matches device.json".to_owned()
                        } else {
                            "decoded adi state differs from device.json".to_owned()
                        },
                    );
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg.to_lowercase().contains("authentication") {
                    record(
                        &mut checks,
                        &mut errors,
                        &format!("{prefix}.tag"),
                        false,
                        format!("ADI authentication tag mismatch (key source={hw_src}): {msg}"),
                    );
                } else {
                    record(
                        &mut checks,
                        &mut errors,
                        &format!("{prefix}.body"),
                        false,
                        format!("state body decode/validation failed: {msg}"),
                );
                }
            }
        }
    }

    // 6. 最低充分性：device.json 或（reference identity + adi 文件）至少其一。
    if !device_path.is_file() && !(ref_identity.is_some() && !adi_paths.is_empty()) {
        record(
            &mut checks,
            &mut errors,
            "sufficiency",
            false,
            "incomplete device directory: requires device.json or both reference identity.json and adi*.pb".to_owned(),
        );
    }

    let ok = errors.is_empty() && !checks.is_empty();
    Ok(verify_payload(ok, &target, layout, checks, errors, warnings))
}

fn verify_payload(
    ok: bool,
    target: &Path,
    layout: &str,
    checks: Vec<Value>,
    errors: Vec<String>,
    warnings: Vec<Value>,
) -> Value {
    json!({
        "ok": ok,
        "state_dir": target.to_string_lossy(),
        "layout": layout,
        "checks": checks,
        "errors": errors,
        "warnings": warnings,
    })
}

/// 为「目标不得位于源内」检查解析路径：绝对化后，找最深的存在前缀做 canonicalize
/// （解符号链接与 ..，Windows 上会带 `\\?\` 前缀），再拼回缺失组件——保证 src 与 dst
/// 的格式一致，`starts_with` 包含判断才可靠。
fn canonical_or_absolute(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let components: Vec<_> = abs.components().collect();
    for i in (1..=components.len()).rev() {
        let prefix: PathBuf = components[..i].iter().collect();
        if let Ok(canon) = std::fs::canonicalize(&prefix) {
            let mut out = canon;
            for comp in &components[i..] {
                out.push(comp.as_os_str());
            }
            return out;
        }
    }
    abs
}

fn verify_errors(result: &Value) -> Vec<String> {
    result["errors"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// 导出设备身份文件（hiro `export_device`）：先 verify 源，再复制 identity root 文件
/// （可选含 session 文件）到目标，最后 verify 目标。全离线。
pub fn export_device(
    source_dir: &str,
    dest_dir: &str,
    include_sessions: bool,
    overwrite: bool,
) -> Result<Value> {
    let src = expanduser(source_dir);
    let dst = expanduser(dest_dir);

    let verification = verify_device(source_dir, None)?;
    if verification["ok"] != Value::Bool(true) {
        return Err(Error::new(format!(
            "cannot export invalid device directory: {}",
            verify_errors(&verification).join("; ")
        )));
    }

    let src_resolved = canonical_or_absolute(&src);
    let dst_resolved = canonical_or_absolute(&dst);
    if dst_resolved == src_resolved || dst_resolved.starts_with(&src_resolved) {
        return Err(Error::new(
            "export destination must not be inside or equal to the source directory".to_owned(),
        ));
    }

    if dst.exists() {
        if !dst.is_dir() {
            return Err(Error::new(format!(
                "export destination exists and is not a directory: {dest_dir}"
            )));
        }
        let has_entries = fs::read_dir(&dst)
            .map(|rd| rd.count() > 0)
            .unwrap_or(false);
        if has_entries && !overwrite {
            return Err(Error::new(format!(
                "export destination is not empty (pass --overwrite): {dest_dir}"
            )));
        }
    }

    fs::create_dir_all(&dst).map_err(|e| Error::new(format!("create dest: {e}")))?;

    let mut entries: Vec<PathBuf> = fs::read_dir(&src)
        .map_err(|e| Error::new(format!("read src: {e}")))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    let mut copied: Vec<Value> = Vec::new();
    for entry in entries {
        if !entry.is_file() {
            continue;
        }
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let is_identity = is_identity_root_filename(&name);
        let is_session = include_sessions && SESSION_FILES.contains(&name.as_str());
        if is_identity || is_session {
            let target_file = dst.join(&name);
            fs::copy(&entry, &target_file)
                .map_err(|e| Error::new(format!("copy {name}: {e}")))?;
            let size = fs::metadata(&target_file).map(|m| m.len()).unwrap_or(0);
            copied.push(json!({
                "name": name,
                "size": size,
                "sha256_prefix": sha256_prefix(&target_file, 8),
                "role": file_role(&name),
            }));
        }
    }

    if copied.is_empty() {
        return Err(Error::new(
            "source directory contains no exportable device files".to_owned(),
        ));
    }

    let post_check = verify_device(dest_dir, None)?;
    if post_check["ok"] != Value::Bool(true) {
        return Err(Error::new(format!(
            "exported device failed verification: {}",
            verify_errors(&post_check).join("; ")
        )));
    }

    Ok(json!({
        "source_dir": source_dir,
        "dest_dir": dest_dir,
        "include_sessions": include_sessions,
        "files": copied,
        "verified": true,
    }))
}

/// 导入设备目录（hiro `import_device_dir`）：支持 reference ADI 目录或 hiro 设备/导出目录，
/// 不修改源。生成目标 device.json（+ reference 源的 store-identity.json），最后 verify 目标。
pub fn import_device_dir(
    source_dir: &str,
    target_state_dir: &str,
    adi_name: &str,
    storefront: Option<&str>,
    overwrite: bool,
) -> Result<Value> {
    let src = expanduser(source_dir);
    let dst = expanduser(target_state_dir);

    if !src.exists() || !src.is_dir() {
        return Err(Error::new(format!(
            "source device directory does not exist: {source_dir}"
        )));
    }
    let src_resolved = canonical_or_absolute(&src);
    let dst_resolved = canonical_or_absolute(&dst);
    if dst_resolved == src_resolved || dst_resolved.starts_with(&src_resolved) {
        return Err(Error::new(
            "target state directory must not be inside or equal to the source directory".to_owned(),
        ));
    }
    if dst.exists() {
        if !dst.is_dir() {
            return Err(Error::new(format!(
                "target state path is not a directory: {target_state_dir}"
            )));
        }
        if !overwrite && dst.join(DEVICE_FILE).exists() {
            return Err(Error::new(format!(
                "target state directory already contains device.json (use --overwrite): {target_state_dir}"
            )));
        }
    }

    let has_device = src.join(DEVICE_FILE).is_file();
    let has_adi = src.join(adi_name).is_file();
    let mut is_ref_source = false;
    let ident_path = src.join(IDENTITY_NAME);
    if ident_path.is_file() && has_adi {
        if let (Some(data), None) = read_json_dict(&ident_path) {
            if is_reference_identity_dict(&data) {
                is_ref_source = true;
            }
        }
    }

    if !has_device && !is_ref_source {
        let ver = verify_device(source_dir, if has_adi { Some(adi_name) } else { None })?;
        let errs = verify_errors(&ver);
        let detail = if errs.is_empty() {
            "unsupported layout".to_owned()
        } else {
            errs.join("; ")
        };
        return Err(Error::new(format!("cannot import state directory: {detail}")));
    }

    fs::create_dir_all(&dst).map_err(|e| Error::new(format!("create target: {e}")))?;

    let profile: DeviceProfile;
    let source_layout: String;
    if has_device {
        let ver = verify_device(source_dir, None)?;
        if ver["ok"] != Value::Bool(true) {
            return Err(Error::new(format!(
                "source device directory failed verification: {}",
                verify_errors(&ver).join("; ")
            )));
        }
        let (dev_data, err) = read_json_dict(&src.join(DEVICE_FILE));
        let mut dev_data = match dev_data {
            Some(d) => d,
            None => return Err(Error::new(err.unwrap_or_else(|| "cannot read device.json".to_owned()))),
        };
        if let Some(sf) = storefront {
            dev_data["storefront"] = json!(sf);
        }
        profile = DeviceProfile::from_dict(&dev_data)
            .map_err(|e| Error::new(format!("invalid device.json: {e}")))?;
        source_layout = ver["layout"].as_str().unwrap_or("unknown").to_owned();

        fs::write(
            dst.join(DEVICE_FILE),
            serde_json::to_vec_pretty(&profile.to_dict())
                .map_err(|e| Error::new(format!("serialize device.json: {e}")))?,
        )
        .map_err(|e| Error::new(format!("write device.json: {e}")))?;

        let mut entries: Vec<PathBuf> = fs::read_dir(&src)
            .map_err(|e| Error::new(format!("read src: {e}")))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        for entry in entries {
            if !entry.is_file() {
                continue;
            }
            let name = entry
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if name == DEVICE_FILE {
                continue;
            }
            if is_identity_root_filename(&name) {
                fs::copy(&entry, dst.join(&name))
                    .map_err(|e| Error::new(format!("copy {name}: {e}")))?;
            }
        }
    } else {
        let effective_storefront = storefront.unwrap_or(DEFAULT_STOREFRONT);
        let (p, identity) =
            crate::port::import_state_directory(&src.to_string_lossy(), adi_name, effective_storefront)
                .map_err(|e| Error::new(format!("state directory rejected: {e}")))?;
        profile = p;
        source_layout = "reference".to_owned();

        fs::write(
            dst.join(DEVICE_FILE),
            serde_json::to_vec_pretty(&profile.to_dict())
                .map_err(|e| Error::new(format!("serialize device.json: {e}")))?,
        )
        .map_err(|e| Error::new(format!("write device.json: {e}")))?;
        fs::write(
            dst.join(STORE_IDENTITY_FILE),
            serde_json::to_vec_pretty(&json!({
                "guid": identity.guid,
                "device_id": identity.device_id,
                "hardware_hash": hex_encode(&identity.hardware_hash),
            }))
            .map_err(|e| Error::new(format!("serialize store-identity: {e}")))?,
        )
        .map_err(|e| Error::new(format!("write store-identity.json: {e}")))?;
    }

    let post_ver = verify_device(target_state_dir, None)?;
    if post_ver["ok"] != Value::Bool(true) {
        return Err(Error::new(format!(
            "imported state failed verification: {}",
            verify_errors(&post_ver).join("; ")
        )));
    }

    Ok(json!({
        "state": target_state_dir,
        "source_layout": source_layout,
        "guid_shape": classify_guid_shape(&profile.guid),
        "storefront": profile.storefront,
        "profile": format!("{:x}", profile.state.profile),
        "verified": true,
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
