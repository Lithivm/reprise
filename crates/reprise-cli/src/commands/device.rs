//! `reprise device list/show/verify/export/import`：本地设备身份检查与管理（hiro
//! `device_cli.py` `_device_list`/`_device_show`/`_device_verify`/`_device_export`/`_device_import`）。
//! 业务逻辑在 `reprise_runtime::device_admin`。
//!
//! `device new/slots/unbind` 均已实现（new 会生成并持久化新设备身份）。

use std::sync::Arc;

use serde_json::{json, Value};

use reprise_net::error::Result;
use reprise_net::{HttpAll, UreqClient};
use reprise_runtime::device_admin::{
    classify_guid_shape, export_device, import_device_dir, list_devices, mask_identifier,
    remove_device, show_device, verify_device,
};
use reprise_runtime::device_remote::{list_device_slots, remove_device_slot};
use reprise_runtime::runtime::{CreateOptions, Runtime};

use crate::cli::{
    DeviceExportArgs, DeviceImportArgs, DeviceListArgs, DeviceNewArgs, DeviceRemoveArgs,
    DeviceSelectArgs, DeviceSlotsArgs, DeviceUnbindArgs, DeviceVerifyArgs,
};
use crate::output::emit_action_output;

fn print_json(payload: &Value) {
    match serde_json::to_string_pretty(payload) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("error: failed to serialize result: {error}"),
    }
}

/// `reprise device list`：扫描状态根下的设备目录。
pub fn list(args: &DeviceListArgs) -> Result<i32> {
    let result = list_devices(&args.state)?;
    print_json(&result);
    Ok(0)
}

/// `reprise device show`：单个设备目录的脱敏摘要。`--device` 优先，否则用 `--state`。
pub fn show(args: &DeviceSelectArgs) -> Result<i32> {
    let target = args.device.as_deref().unwrap_or(args.state.as_str());
    let summary = show_device(target)?;
    print_json(&summary);
    Ok(0)
}

/// `reprise device new`：生成并持久化新设备身份（hiro `_device_new`）。
pub fn new(args: &DeviceNewArgs, json: bool, quiet: bool) -> Result<i32> {
    if args.cacert.is_some() || args.insecure {
        eprintln!("warning: --cacert/--insecure are not supported yet; ignored");
    }
    let http = match args.proxy.as_deref() {
        Some(url) => Some(Arc::new(UreqClient::with_proxy_url(url)?) as Arc<dyn HttpAll>),
        None => None,
    };
    let runtime = Runtime::create_with(
        &args.state,
        &CreateOptions {
            http,
            backend: "port",
            ..Default::default()
        },
    )?;
    let profile = runtime.provision_device(
        &args.username,
        args.start_url.as_deref(),
        args.storefront.as_deref(),
    )?;
    let payload = json!({
        "android_id": profile.android_id,
        "guid": profile.guid,
        "storefront": profile.storefront,
        "state": runtime.state_dir.display().to_string(),
    });
    let summary = format!(
        "device new: state={} | storefront={} | android_id={} | guid={} ({})",
        payload["state"].as_str().unwrap_or(""),
        payload["storefront"].as_str().unwrap_or(""),
        payload["android_id"].as_str().unwrap_or(""),
        classify_guid_shape(payload["guid"].as_str().unwrap_or("")),
        mask_identifier(payload["guid"].as_str().unwrap_or("")),
    );
    emit_action_output(json, quiet, &payload, &summary);
    Ok(0)
}

/// `reprise device remove`：备份后移除设备目录（需 `--yes`）。
/// hiro `_device_remove` 用 `emit_action_output`（json/quiet 感知）。
pub fn remove(args: &DeviceRemoveArgs, json: bool, quiet: bool) -> Result<i32> {
    let target = args.device.as_deref().unwrap_or(args.state.as_str());
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let result = remove_device(target, args.yes, now_unix)?;
    let summary = format!(
        "device remove: removed={} | backup={} | files={}",
        result["removed"].as_str().unwrap_or(""),
        result["backup"].as_str().unwrap_or(""),
        result["files_backed_up"].as_u64().unwrap_or(0),
    );
    emit_action_output(json, quiet, &result, &summary);
    Ok(0)
}

/// `reprise device verify`：校验设备目录完整性（hiro `_device_verify`：print_json，
/// ok→0 / 失败→1）。
pub fn verify(args: &DeviceVerifyArgs) -> Result<i32> {
    let target = args.device.as_deref().unwrap_or(args.state.as_str());
    let result = verify_device(target, args.name.as_deref())?;
    print_json(&result);
    Ok(if result["ok"] == Value::Bool(true) { 0 } else { 1 })
}

/// `reprise device slots`：查看账号绑定的远程设备槽位（hiro `_device_slots`，只读）。
/// 业务逻辑在 `reprise_runtime::device_remote::list_device_slots`。
pub fn slots(args: &DeviceSlotsArgs) -> Result<i32> {
    // store profile（device.json）默认在 state 目录；--store-state 可覆盖。
    let store_state = args.store_state.as_deref().unwrap_or(args.state.as_str());
    let runtime = Runtime::create_with(
        &args.state,
        &CreateOptions {
            store_state: Some(store_state),
            backend: "port",
            ..Default::default()
        },
    )?;
    let local_dirs = [
        Some(std::path::Path::new(store_state)),
        Some(std::path::Path::new(args.state.as_str())),
    ];
    let report = list_device_slots(&runtime, Some(store_state), args.full_guid, &local_dirs)?;
    print_json(&report);
    Ok(0)
}

/// `reprise device unbind`：解绑远程设备槽位（hiro `_device_unbind`，破坏性——
/// 需 `--yes`）。业务逻辑在 `reprise_runtime::device_remote::remove_device_slot`。
pub fn unbind(args: &DeviceUnbindArgs, json: bool, quiet: bool) -> Result<i32> {
    let store_state = args.store_state.as_deref().unwrap_or(args.state.as_str());
    let runtime = Runtime::create_with(
        &args.state,
        &CreateOptions {
            store_state: Some(store_state),
            backend: "port",
            ..Default::default()
        },
    )?;
    let local_dirs = [
        Some(std::path::Path::new(store_state)),
        Some(std::path::Path::new(args.state.as_str())),
    ];
    let result = remove_device_slot(
        &runtime,
        Some(store_state),
        args.guid.as_deref(),
        args.index,
        args.skip_preflight,
        args.yes,
        &local_dirs,
    )?;
    let target = result.get("target").and_then(Value::as_object);
    let label = target
        .and_then(|t| t.get("device_name").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .or_else(|| target.and_then(|t| t.get("guid_preview").and_then(Value::as_str)))
        .unwrap_or("unknown");
    let shape = target
        .and_then(|t| t.get("guid_shape").and_then(Value::as_str))
        .unwrap_or("");
    let target_str = if shape.is_empty() {
        label.to_owned()
    } else {
        format!("{label} ({shape})")
    };
    let summary = format!(
        "device unbind: target={target_str} | pod={} | method={} | status={}",
        result["pod"].as_str().unwrap_or(""),
        result["method"].as_str().unwrap_or(""),
        result["http_status"].as_u64().unwrap_or(0),
    );
    emit_action_output(json, quiet, &result, &summary);
    Ok(0)
}

/// `reprise device export`：导出设备身份文件（hiro `_device_export`：print_json）。
pub fn export(args: &DeviceExportArgs) -> Result<i32> {
    let source = args.device.as_deref().unwrap_or(args.state.as_str());
    let result = export_device(source, &args.dest, args.include_sessions, args.overwrite)?;
    print_json(&result);
    Ok(0)
}

/// `reprise device import`：导入设备/ADI 目录（hiro `_device_import`：emit_action_output）。
pub fn import(args: &DeviceImportArgs, json: bool, quiet: bool) -> Result<i32> {
    let result = import_device_dir(
        &args.source,
        &args.state,
        &args.name,
        args.storefront.as_deref(),
        args.overwrite,
    )?;
    let summary = format!(
        "device import: state={} | layout={} | storefront={} | profile={} | guid={} | verified={}",
        result["state"].as_str().unwrap_or(""),
        result["source_layout"].as_str().unwrap_or(""),
        result["storefront"].as_str().unwrap_or(""),
        result["profile"].as_str().unwrap_or(""),
        result["guid_shape"].as_str().unwrap_or(""),
        if result["verified"] == Value::Bool(true) {
            "yes"
        } else {
            "no"
        },
    );
    emit_action_output(json, quiet, &result, &summary);
    Ok(0)
}