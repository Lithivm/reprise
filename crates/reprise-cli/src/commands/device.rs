//! `reprise device list/show`：本地设备身份检查（hiro `device_cli.py`
//! `_device_list`/`_device_show`）。两者都直接输出 JSON（hiro `print_json`），
//! 业务逻辑在 `reprise_runtime::device_admin`。
//!
//! `device new/import/verify/export/remove/slots/unbind` 留待后续（见 TODO.md）。

use serde_json::Value;

use reprise_net::error::Result;
use reprise_runtime::device_admin::{list_devices, show_device};

use crate::cli::{DeviceListArgs, DeviceSelectArgs};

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