//! `reprise login`：hiro `cli.py` `_login`。
//!
//! 直接登录商店（Android native）并持久化可复用会话。首启（store 目录为空）
//! 时由 runtime 现场自举供应 ADI（见 `reprise-runtime`）。
//!
//! 与 hiro 的差异：密码经 `--password-file`、TTY 隐藏输入（getpass 等价）或 stdin
//! 提供（agent 友好）；2FA `file:` 轮询消费文件、`cmd:` 经平台 shell 执行、未指定
//! 通道且 TTY 下交互式提示。

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

use reprise_net::error::{Error, Result};
use reprise_net::UreqClient;
use reprise_net::HttpAll;
use reprise_runtime::resilience::LoginOptions;
use reprise_runtime::runtime::{CreateOptions, Runtime};

use crate::cli::LoginArgs;
use crate::output::emit_action_output;

fn read_password(args: &LoginArgs) -> Result<String> {
    if let Some(path) = args.password_file.as_deref() {
        let text = std::fs::read_to_string(path).map_err(|e| {
            Error::new(format!("failed to read password file {path:?}: {e}"))
        })?;
        return Ok(text.trim().to_owned());
    }
    // 无 --password-file：交互 TTY 隐藏输入（hiro getpass 等价，提示走 stderr 保持 stdout 干净）；
    // 非 TTY（agent/管道）读 stdin。
    if std::io::stdin().is_terminal() {
        eprint!("account password: ");
        let password = rpassword::read_password()
            .map_err(|e| Error::new(format!("failed to read password: {e}")))?;
        eprintln!();
        if password.is_empty() {
            return Err(Error::new(
                "password is required (use --password-file or pipe it to stdin)",
            ));
        }
        return Ok(password);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| {
        Error::new(format!("failed to read password from stdin: {e} (use --password-file)"))
    })?;
    let password = line.trim().to_owned();
    if password.is_empty() {
        return Err(Error::new(
            "password is required (use --password-file or pipe it to stdin)",
        ));
    }
    Ok(password)
}

/// 构造 2FA 提供器（hiro `_two_factor`）。
fn make_two_factor(channel: Option<&str>) -> Result<Box<dyn FnMut() -> String>> {
    match channel {
        None => {
            // hiro `_two_factor(None)`：TTY 下交互式提示 6 位码；非 TTY 静默读 stdin。
            let interactive = std::io::stdin().is_terminal();
            Ok(Box::new(move || {
                if interactive {
                    eprintln!(
                        "6-digit two-factor authentication (2FA) code required (check your trusted device)"
                    );
                    eprint!("verification code: ");
                }
                let mut line = String::new();
                match std::io::stdin().read_line(&mut line) {
                    Ok(_) => line.trim().to_owned(),
                    Err(_) => String::new(),
                }
            }))
        }
        Some(channel) if channel.starts_with("file:") => {
            let target = PathBuf::from(&channel[5..]);
            Ok(Box::new(move || {
                eprintln!("waiting for 6-digit 2FA code file: {}", target.display());
                for _ in 0..200 {
                    if target.is_file() {
                        if let Ok(text) = std::fs::read_to_string(&target) {
                            let code = text.trim().to_owned();
                            if !code.is_empty() {
                                // 消费文件（hiro unlink）。
                                let _ = std::fs::remove_file(&target);
                                return code;
                            }
                        }
                    }
                    thread::sleep(Duration::from_secs(3));
                }
                eprintln!("timed out waiting for {}", target.display());
                String::new()
            }))
        }
        Some(channel) if channel.starts_with("cmd:") => {
            let command = channel[4..].to_owned();
            Ok(Box::new(move || {
                let output = platform_shell_output(&command);
                output.unwrap_or_default()
            }))
        }
        Some(other) => Err(Error::new(format!("unknown 2FA channel: {other:?}"))),
    }
}

#[cfg(windows)]
fn platform_shell_output(command: &str) -> Option<String> {
    std::process::Command::new("cmd")
        .args(["/C", command])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

#[cfg(unix)]
fn platform_shell_output(command: &str) -> Option<String> {
    std::process::Command::new("sh")
        .args(["-c", command])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

/// `reprise login` 主流程。
pub fn execute(args: &LoginArgs, json: bool, quiet: bool) -> Result<i32> {
    let password = read_password(args)?;
    let mut two_factor = make_two_factor(args.two_factor.as_deref())?;
    let two_factor_ref: Option<&mut dyn FnMut() -> String> = Some(&mut two_factor);

    let store_state = args.store_state.clone().unwrap_or_else(|| args.state.clone());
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

    let summary = runtime.login(LoginOptions {
        email: &args.email,
        password: &password,
        two_factor: two_factor_ref,
        store_state: Some(&store_state),
        session_out: args.session_out.as_deref().map(Path::new),
    })?;

    let payload = json!({
        "dsid": summary.dsid,
        "storefront": summary.storefront,
        "session": summary.session.display().to_string(),
    });
    emit_action_output(json, quiet, &payload, &format_login_summary(&payload));
    Ok(0)
}

/// hiro `_format_login_summary`（简化：storefront + session 路径）。
fn format_login_summary(payload: &Value) -> String {
    let storefront = payload.get("storefront").and_then(Value::as_str).unwrap_or("");
    let session = payload.get("session").and_then(Value::as_str).unwrap_or("");
    let mut parts: Vec<String> = Vec::new();
    if !storefront.is_empty() {
        parts.push(format!("storefront={storefront}"));
    }
    if !session.is_empty() {
        parts.push(format!("session={session}"));
    }
    if parts.is_empty() {
        "login: ok".to_owned()
    } else {
        format!("login: {}", parts.join(" | "))
    }
}