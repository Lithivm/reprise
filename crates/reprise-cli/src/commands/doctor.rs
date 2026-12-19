//! `reprise doctor`：本地能力与状态就绪诊断（hiro `cli.py` `_doctor`）。
//!
//! 输出 JSON 报告（hiro `print_json`）；业务逻辑在 `reprise_runtime::doctor`。
//! `--net` 端点探测与 `--selftest`（kotone 自检）尚未实现（网络/外部工具后置），
//! 警告后忽略，仍输出离线状态报告。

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
    if args.net {
        eprintln!(
            "warning: `--net` 端点探测尚未实现（网络后置），仅输出离线状态报告"
        );
    }
    if args.selftest {
        eprintln!("warning: `--selftest`（kotone 自检）不适用于 reprised，已忽略");
    }
    let report = build_doctor_report(&args.state, args.cert.as_deref());
    print_json(&report);
    Ok(0)
}