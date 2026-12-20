//! `reprise doctor`：本地能力与状态就绪诊断（hiro `cli.py` `_doctor`）。
//!
//! 输出 JSON 报告（hiro `print_json`）；业务逻辑在 `reprise_runtime::doctor`。
//! `--net` 做远程端点探测（[`reprise_runtime::doctor::probe_net`]，只读 GET）；
//! `--selftest`（kotone 自检）不适用于 reprised，警告后忽略。

use serde_json::Value;

use reprise_net::error::Result;
use reprise_runtime::doctor::build_doctor_report;

use crate::cli::DoctorArgs;

fn print_json(payload: &Value) {
    match serde_json::to_string_pretty(payload) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("error: failed to serialize result: {error}"),
    }
}

/// `reprise doctor`：构建并输出状态就绪报告。
pub fn doctor(args: &DoctorArgs) -> Result<i32> {
    let mut report = build_doctor_report(&args.state, args.cert.as_deref());
    if args.net {
        // hiro `probe_endpoints`：探测远程端点可达性（只读 GET，无需会话）。
        report["net"] = reprise_runtime::doctor::probe_net();
    }
    if args.selftest {
        eprintln!("warning: `--selftest` (kotone self-check) is not applicable to reprised; ignored");
    }
    print_json(&report);
    Ok(0)
}