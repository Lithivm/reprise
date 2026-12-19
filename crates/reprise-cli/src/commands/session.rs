//! `reprise session show/check`：hiro `cli.py` `_session_show`/`_session_check`。
//!
//! 两者都直接输出 JSON（hiro `print_json`），不走 `--json` 开关。
//! `check` 在线探测（<=2 请求），无效时退出码 1 并给出 guidance。

use std::sync::Arc;

use serde_json::Value;

use reprise_net::error::Result;
use reprise_net::net::Clock;
use reprise_net::UreqClient;
use reprise_net::HttpAll;
use reprise_runtime::session::{
    check_session_online, resolve_session_target, summarize_session_file, SessionCheckOptions,
};

use crate::cli::{SessionCheckArgs, SessionShowArgs};

fn print_json(payload: &Value) {
    match serde_json::to_string_pretty(payload) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("error: failed to serialize result: {error}"),
    }
}

/// `reprise session show`：本地会话摘要（零凭据值）。
pub fn show(args: &SessionShowArgs) -> Result<i32> {
    let target =
        resolve_session_target(args.path.as_deref(), args.session.as_deref(), &args.state)?;
    let summary = summarize_session_file(&target.to_string_lossy(), None)?;
    print_json(&summary);
    Ok(0)
}

/// `reprise session check`：在线轻量校验（hiro 默认 budget=2 请求）。
pub fn check(args: &SessionCheckArgs) -> Result<i32> {
    let target =
        resolve_session_target(args.path.as_deref(), args.session.as_deref(), &args.state)?;
    let http: Arc<dyn HttpAll> = match args.proxy.as_deref() {
        Some(url) => Arc::new(UreqClient::with_proxy_url(url)?),
        None => Arc::new(UreqClient::new()),
    };
    let clock = Arc::new(Clock::new(0.0));
    let options = SessionCheckOptions {
        store_state: args.store_state.as_deref(),
        ..SessionCheckOptions::new(&args.state)
    };
    let result = check_session_online(&target.to_string_lossy(), http, clock, &options)?;
    print_json(&result);
    if result.get("valid").and_then(Value::as_bool) != Some(true) {
        let reason = result
            .get("reason")
            .or_else(|| result.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("invalid");
        let guidance = result
            .get("guidance")
            .and_then(Value::as_str)
            .unwrap_or("Next: run `reprise login` to refresh your session.");
        eprintln!("error: session check failed ({reason}): {guidance}");
        return Ok(1);
    }
    Ok(0)
}