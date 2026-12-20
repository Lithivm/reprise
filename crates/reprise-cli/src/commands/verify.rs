//! `reprise verify`：完整性校验（M5⑦）。
//!
//! 离线校验单个文件的大小与 MD5（与网易云引擎落盘校验同一套：MD5 + 大小）。
//! 缺省只报告不校验；给定 `--md5`/`--size` 时逐项比对，全部通过退出码 0，
//! 否则 1。agent 可在校验解密/下载产物时复用，无需重新下载。

use std::path::Path;

use serde_json::json;

use reprise_net::error::{Error, Result};

use crate::cli::VerifyArgs;
use crate::config::RepriseConfig;
use crate::output::{emit_action_output, exit_codes};

/// 子命令入口。
pub fn execute(args: &VerifyArgs, _config: &RepriseConfig, json_out: bool, quiet: bool) -> Result<i32> {
    let path = Path::new(&args.file);
    let meta = std::fs::metadata(path)
        .map_err(|e| Error::new(format!("cannot read file {}: {e}", args.file)))?;
    let size = meta.len();

    let data = std::fs::read(path)
        .map_err(|e| Error::new(format!("failed to read file {}: {e}", args.file)))?;
    let md5 = reprise_crypto::md5::md5(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();

    let mut mismatches: Vec<String> = Vec::new();
    if let Some(expected) = args.size {
        if size != expected {
            mismatches.push(format!("size mismatch (expected {expected}, got {size})"));
        }
    }
    if let Some(expected) = args.md5.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        if !md5.eq_ignore_ascii_case(expected) {
            mismatches.push(format!("MD5 mismatch (expected {expected}, got {md5})"));
        }
    }

    let ok = mismatches.is_empty();
    let payload = json!({
        "file": args.file,
        "size": size,
        "md5": md5,
        "ok": ok,
        "mismatches": mismatches,
    });
    let summary = if ok {
        format!("{}: verified ok ({} bytes, MD5 {})", args.file, size, md5)
    } else {
        format!("{}：{}", args.file, mismatches.join("；"))
    };
    emit_action_output(json_out, quiet, &payload, &summary);
    Ok(if ok {
        exit_codes::OK
    } else {
        exit_codes::ACTION_FAILED
    })
}