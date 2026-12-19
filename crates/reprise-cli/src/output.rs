//! 输出契约（hiro `log.py` 的 `print_json` / `emit_action_output`）。
//!
//! - `--json`：完整结果 JSON（stdout，缩进 2）；
//! - 否则非 `--quiet`：人类可读摘要（stdout）；
//! - `--quiet`：stdout 静默（错误仍走 stderr）。
//!
//! 日志/进度/诊断一律走 stderr（`reprise_net::log`），stdout 只承载结果。

use serde_json::Value;

/// 动作最终输出（hiro `emit_action_output(args, payload, summary)`）。
pub fn emit_action_output(json: bool, quiet: bool, payload: &Value, summary: &str) {
    if json {
        match serde_json::to_string_pretty(payload) {
            Ok(text) => println!("{text}"),
            Err(error) => eprintln!("failed to serialize result: {error}"),
        }
        return;
    }
    if quiet {
        return;
    }
    if !summary.is_empty() {
        println!("{summary}");
    }
}

/// 语义化退出码（设计原则：稳定契约）。
pub mod exit_codes {
    /// 成功。
    pub const OK: i32 = 0;
    /// 动作失败（下载/会话/校验错误）。
    pub const ACTION_FAILED: i32 = 1;
    /// 配置错误（hiro：config 加载失败返回 2）。
    pub const CONFIG: i32 = 2;
}