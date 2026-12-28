//! 输出契约（agent 友好）：
//!
//! - stdout 只承载结果（`--json` 或人类可读摘要）；日志/进度/错误走 stderr；
//! - `--json` 时 **成功与失败都是单个合法 JSON 文档**：
//!   - 成功：`{"ok": true, ...原 payload 字段}`，部分失败另有 `errors: [{subject, message}]`；
//!   - 致命错误：`{"ok": false, "error": {"code", "message", "hint"}, "exit_code"}`；
//! - 语义化退出码：0 成功 / 1 动作失败 / 2 用法或配置错误。

use serde_json::{json, Map, Value};

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("failed to serialize result: {error}"),
    }
}

/// 统一结果形状：补 `ok`，并把各命令的 `failed`/`failures` 归一化到 `errors`。
fn normalize_result(payload: &Value, ok: bool) -> Value {
    let mut value = payload.clone();
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ok".to_owned(), json!(ok));
        if !ok || obj.contains_key("failed") || obj.contains_key("failures") {
            let errors = obj
                .get("errors")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_else(|| normalized_errors(obj));
            if !errors.is_empty() {
                obj.insert("errors".to_owned(), json!(errors));
            }
        }
    }
    value
}

fn normalized_errors(obj: &Map<String, Value>) -> Vec<Value> {
    let Some(items) = obj
        .get("failed")
        .or_else(|| obj.get("failures"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items.iter().map(normalize_error_item).collect()
}

fn normalize_error_item(item: &Value) -> Value {
    let subject = [
        "album",
        "path",
        "title",
        "url",
        "adam_id",
        "id",
        "target",
        "source_id",
    ]
    .iter()
    .find_map(|key| item.get(key).and_then(Value::as_str))
    .unwrap_or("");
    let message = ["error", "error_type", "message"]
        .iter()
        .find_map(|key| item.get(key).and_then(Value::as_str))
        .unwrap_or("failed");
    json!({ "subject": subject, "message": message })
}

/// 动作最终输出（hiro `emit_action_output(args, payload, summary)`）。
pub fn emit_action_output(json: bool, quiet: bool, payload: &Value, summary: &str) {
    emit_action_result(json, quiet, payload, summary, true);
}

/// 带完整成功状态的输出：部分失败传 `ok = false`，退出码由调用方按既有契约决定。
pub fn emit_action_result(json: bool, quiet: bool, payload: &Value, summary: &str, ok: bool) {
    if json {
        print_json(&normalize_result(payload, ok));
        return;
    }
    if quiet {
        return;
    }
    if !summary.is_empty() {
        println!("{summary}");
    }
}

/// 错误分类：给 agent 一个稳定的 `code` 与可行动 `hint`，用于决定是否重试。
fn classify_error(message: &str, code: &str, exit_code: i32) -> (&'static str, Option<&'static str>) {
    if exit_code == exit_codes::CONFIG {
        return match code {
            "usage_error" => (
                "usage_error",
                Some("run `reprise <command> --help` or `reprise schema --json` for valid arguments"),
            ),
            _ => (
                "config_error",
                Some("check --config path and TOML syntax; [gui] and [library] sections are CLI-internal"),
            ),
        };
    }
    let msg = message.to_ascii_lowercase();
    if msg.contains("pass --yes") || msg.contains("is destructive") {
        return (
            "confirmation_required",
            Some("rerun with --yes to confirm this destructive action"),
        );
    }
    if msg.starts_with("unknown ")
        || msg.starts_with("invalid ")
        || msg.contains("conflicts with")
        || msg.contains("must be one of")
        || msg.contains("out of range")
        || msg.contains("no tag fields")
        || msg.contains("no tracks selected")
        || msg.contains("no files selected")
    {
        return ("invalid_argument", None);
    }
    if msg.contains("not found") {
        return ("not_found", None);
    }
    ("action_failed", None)
}

/// 统一的致命错误输出（stderr 文本 + `--json` 时的 stdout 结构化错误）。
pub fn emit_error(json: bool, error: &str, code: &str, exit_code: i32) {
    eprintln!("error: {error}");
    emit_json_error(json, error, code, exit_code);
}

/// 仅输出结构化 JSON 错误（调用方已自行向 stderr 打印诊断时使用）。
pub fn emit_json_error(json: bool, error: &str, code: &str, exit_code: i32) {
    if json {
        let (kind, hint) = classify_error(error, code, exit_code);
        print_json(&json!({
            "ok": false,
            "error": {
                "code": kind,
                "message": error,
                "hint": hint,
            },
            "exit_code": exit_code,
        }));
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
