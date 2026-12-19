//! `reprise repair-alac`：hiro `cli.py` `_repair_alac`。
//!
//! 扫描 ALAC MP4/M4A，报告或修复损坏的 escape 帧（END=111 + 零填充，bit-perfect）。
//! 修复后可嵌入 `----:com.apple.iTunes:AlacBroken` 诊断 freeform 标签
//! （hiro `write_alac_broken_tag`，reprised 用 `pipeline::write_mp4_freeform_tag` 接线）。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use reprise_crypto::alac_repair::{
    format_alac_broken_tag, repair_alac_file, scan_alac_file, AlacBrokenRef, BrokenTagOptions,
    RepairParams,
};
use reprise_crypto::mp4::{FREE_FORM_MEAN, MP4_ALAC_BROKEN_KEY};
use reprise_crypto::pipeline::write_mp4_freeform_tag;
use reprise_net::error::{Error, Result};

use crate::cli::RepairAlacArgs;
use crate::output::emit_action_output;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn broken_tag_options() -> BrokenTagOptions<'static> {
    BrokenTagOptions {
        checked_at_unix: Some(now_unix()),
        by: "reprise",
        ..Default::default()
    }
}

/// `reprise repair-alac` 主流程。
pub fn execute(args: &RepairAlacArgs, json: bool, quiet: bool) -> Result<i32> {
    let path = Path::new(&args.input);
    if !path.is_file() {
        return Err(Error::new(format!(
            "input file not found (path={})",
            path.display()
        )));
    }
    let scan = scan_alac_file(path)?;
    let mut summary = json!({
        "path": path.display().to_string(),
        "container": scan.container_kind,
        "frames": scan.total_frames,
        "escape_frames": scan.escape_frames,
        "damaged": scan.damaged_frames.len(),
        "repaired": 0,
        "dry_run": args.dry_run,
    });

    if !scan.damaged_frames.is_empty() {
        if args.dry_run {
            let tag = format_alac_broken_tag(Some(AlacBrokenRef::Scan(&scan)), &broken_tag_options());
            summary["alac_broken"] = Value::String(tag);
        } else {
            let out = args.out.as_deref().map(Path::new);
            let params = RepairParams {
                order: args.order,
                half_window: args.half_window,
                ..RepairParams::default()
            };
            let report = repair_alac_file(path, out, &params)?;
            let target_out = out
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.to_path_buf());
            let tag =
                format_alac_broken_tag(Some(AlacBrokenRef::Repair(&report)), &broken_tag_options());
            if !tag.is_empty() && !args.no_tag {
                write_mp4_freeform_tag(
                    &target_out,
                    MP4_ALAC_BROKEN_KEY,
                    &tag,
                    FREE_FORM_MEAN,
                    true,
                )?;
            }
            summary["repaired"] = json!(report.repaired_count);
            summary["output"] = Value::String(target_out.display().to_string());
            if !tag.is_empty() {
                summary["alac_broken"] = Value::String(tag);
            }
        }
    }

    emit_action_output(json, quiet, &summary, &format_repair_alac(&summary));
    Ok(0)
}

/// hiro `_format_repair_alac`：单行人类可读摘要。
fn format_repair_alac(summary: &Value) -> String {
    let damaged = summary.get("damaged").and_then(Value::as_u64).unwrap_or(0);
    let frames = summary.get("frames").and_then(Value::as_u64).unwrap_or(0);
    if damaged == 0 {
        return format!("repair-alac: {frames} frame(s) scanned, no damage found");
    }
    if summary.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
        return format!(
            "repair-alac: {damaged} damaged frame(s) found (dry run, nothing written)"
        );
    }
    let repaired = summary.get("repaired").and_then(Value::as_u64).unwrap_or(0);
    let output = summary.get("output").and_then(Value::as_str).unwrap_or("");
    format!("repair-alac: repaired {repaired}/{damaged} damaged frame(s) -> {output}")
}