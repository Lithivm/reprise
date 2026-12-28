//! `reprise env`：打印解析后的绝对路径与配置契约，便于 agent 在多工作目录间定位状态。

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::config::RepriseConfig;
use crate::output::{emit_action_output, exit_codes};

pub fn execute(config: &RepriseConfig, json: bool, quiet: bool) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_default();
    let config_path = config
        .path
        .clone()
        .unwrap_or_else(|| cwd.join("reprise.toml"));
    let state_path = cwd.join("state");
    let out = config
        .values_for(&["defaults"])
        .get("out")
        .and_then(|v| v.as_str())
        .unwrap_or("downloads")
        .to_owned();
    let out_path = absolute_or_join(&cwd, &out);
    let payload = json!({
        "cwd": cwd,
        "config": config_path,
        "config_exists": config_path.is_file(),
        "state": state_path,
        "library_db": state_path.join("library.db"),
        "out": out_path,
        "gui_config_shared": false,
        "exit_codes": {
            "ok": exit_codes::OK,
            "action_failed": exit_codes::ACTION_FAILED,
            "config_or_usage": exit_codes::CONFIG,
        },
    });
    emit_action_output(json, quiet, &payload, &format!("config: {}", config_path.display()));
    exit_codes::OK
}

fn absolute_or_join(cwd: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}
