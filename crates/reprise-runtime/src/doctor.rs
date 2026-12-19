//! 本地能力与状态就绪诊断（hiro `doctor.py` 的离线子集）。
//!
//! [`build_doctor_report`] 汇总 device.json / session.json / fps_cert.der 的就绪状态（离线）；
//! [`probe_endpoints`]/[`probe_net`] 提供 `doctor --net` 远程端点探测（hiro `probe_endpoints`，
//! 只读 GET）。kotone 自检（外部工具，reprised 不使用）不在本模块（见 TODO.md）。
//!
//! 与 hiro 的差异：`inspect_key_sources` 的 kotone/classic-VM 部分为 hiro 特有，reprised
//! 改为在报告中给出 device/login 能力信息；FPS 证书就绪仍由 [`inspect_cert_state`] 给出。

use serde_json::{json, Value};

use reprise_auth::live::token::FPS_CERT_URL;
use reprise_auth::profile::DeviceProfile;
use reprise_auth::store::{describe_profile_kind, validate_store_profile};

use crate::port::load_store_session;
use crate::session::expanduser;

use std::collections::BTreeMap;

use reprise_auth::profile::{CONTROL_AGENT, GSA_LOOKUP, STORE_BAG_URL};
use reprise_net::dispatch::PLAY_HOST;
use reprise_net::http::{HttpGet, UreqClient};
use reprise_net::urls::STORE_HOST;

/// 校验 DER 结构（hiro `_validate_der_bytes`）：逐个解析 SEQUENCE(0x30) + 长度，
/// 返回 `None` 表示合法，否则为错误描述。
pub fn validate_der_bytes(data: &[u8]) -> Option<String> {
    if data.is_empty() {
        return Some("certificate payload is empty".to_owned());
    }
    let mut offset = 0usize;
    let total = data.len();
    let mut count = 0usize;
    while offset < total {
        if offset + 2 > total || data[offset] != 0x30 {
            return Some(format!(
                "missing ASN.1 DER SEQUENCE tag (0x30) at offset {offset}"
            ));
        }
        let length_byte = data[offset + 1];
        let header_len;
        let content_len;
        if length_byte < 0x80 {
            header_len = 2;
            content_len = length_byte as usize;
        } else if length_byte == 0x80 {
            return Some(format!(
                "indefinite-length BER encoding is not allowed at offset {offset}"
            ));
        } else {
            let len_octets = (length_byte & 0x7F) as usize;
            if offset + 2 + len_octets > total {
                return Some(format!("truncated DER length header at offset {offset}"));
            }
            header_len = 2 + len_octets;
            content_len = data[offset + 2..offset + header_len]
                .iter()
                .fold(0usize, |acc, &b| (acc << 8) | b as usize);
        }
        let needed = offset
            .checked_add(header_len)
            .and_then(|v| v.checked_add(content_len));
        match needed {
            Some(n) if n > total => {
                return Some(format!(
                    "DER length mismatch at offset {offset} (needs {n} bytes, got {total})"
                ));
            }
            Some(_) => {}
            None => {
                return Some(format!(
                    "DER length mismatch at offset {offset} (length overflow)"
                ));
            }
        }
        offset += header_len + content_len;
        count += 1;
    }
    if count == 0 {
        return Some("certificate payload contained no DER structures".to_owned());
    }
    None
}

/// 截断错误文本到 n 字符（hiro `str(exc)[:160]`）。按字符切片，避免截断多字节 UTF-8。
fn truncate(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// 检查 `<state>/device.json` 的存在性、schema 有效性与 store profile 就绪（hiro
/// `inspect_device_state`）。
pub fn inspect_device_state(state_dir: &str) -> Value {
    let device_path = expanduser(state_dir).join("device.json");
    let path = device_path.to_string_lossy().to_string();
    if !device_path.is_file() {
        return json!({
            "path": path,
            "exists": false,
            "valid": false,
            "store_ready": false,
        });
    }
    let bytes = match std::fs::read(&device_path) {
        Ok(b) => b,
        Err(e) => {
            return json!({
                "path": path,
                "exists": true,
                "valid": false,
                "store_ready": false,
                "error": format!("OSError: {}", truncate(&e.to_string(), 160)),
            });
        }
    };
    let doc: Value = match serde_json::from_slice(&bytes) {
        Ok(d) => d,
        Err(e) => {
            return json!({
                "path": path,
                "exists": true,
                "valid": false,
                "store_ready": false,
                "error": format!("JSONDecodeError: {}", truncate(&e.to_string(), 160)),
            });
        }
    };
    if !doc.is_object() {
        return json!({
            "path": path,
            "exists": true,
            "valid": false,
            "store_ready": false,
            "error": "ValueError: device.json must contain a JSON object",
        });
    }
    let profile = match DeviceProfile::from_dict(&doc) {
        Ok(p) => p,
        Err(e) => {
            return json!({
                "path": path,
                "exists": true,
                "valid": false,
                "store_ready": false,
                "error": format!("ValueError: {}", truncate(&e.to_string(), 160)),
            });
        }
    };
    let kind = describe_profile_kind(&profile);
    let (store_ready, error) = match validate_store_profile(&profile) {
        Ok(()) => (true, None),
        Err(e) => (false, Some(truncate(&e.to_string(), 160))),
    };
    let mut result = json!({
        "path": path,
        "exists": true,
        "valid": true,
        "store_ready": store_ready,
        "profile_kind": kind,
    });
    if let Some(e) = error {
        result["error"] = json!(e);
    }
    result
}

/// 检查 `<state>/session.json` 的存在性与可消费就绪性，不泄露秘密（hiro
/// `inspect_session_state`）。
pub fn inspect_session_state(state_dir: &str) -> Value {
    let session_path = expanduser(state_dir).join("session.json");
    let path = session_path.to_string_lossy().to_string();
    if !session_path.is_file() {
        return json!({
            "path": path,
            "exists": false,
            "valid": false,
            "ready": false,
            "has_dsid": false,
            "has_password_token": false,
            "has_cookies": false,
        });
    }
    let session = match load_store_session(&path) {
        Ok(s) => s,
        Err(e) => {
            return json!({
                "path": path,
                "exists": true,
                "valid": false,
                "ready": false,
                "has_dsid": false,
                "has_password_token": false,
                "has_cookies": false,
                "error": format!("Error: {}", truncate(&e.to_string(), 160)),
            });
        }
    };
    let has_dsid = !session.dsid().is_empty();
    let has_password_token = !session.password_token().is_empty();
    let has_cookies = !crate::run_context::lock_mutex(&session.cookies).cookies.is_empty();
    json!({
        "path": path,
        "exists": true,
        "valid": true,
        "ready": has_dsid && (has_password_token || has_cookies),
        "has_dsid": has_dsid,
        "has_password_token": has_password_token,
        "has_cookies": has_cookies,
    })
}

/// 检查 FPS 证书就绪：显式 `--cert` 或 `<state>/fps_cert.der` 缓存（hiro
/// `inspect_cert_state`）。无缓存且可自动抓取时 `ready=true`、`mode="auto-fetch"`。
pub fn inspect_cert_state(state_dir: &str, cert_path: Option<&str>) -> Value {
    if let Some(cp) = cert_path {
        let target = expanduser(cp);
        let path = target.to_string_lossy().to_string();
        if !target.is_file() {
            return json!({
                "mode": "explicit",
                "path": path,
                "exists": false,
                "valid": false,
                "ready": false,
                "auto_fetch": false,
                "error": format!("certificate file not found: {path}"),
            });
        }
        let data = match std::fs::read(&target) {
            Ok(b) => b,
            Err(e) => {
                return json!({
                    "mode": "explicit",
                    "path": path,
                    "exists": true,
                    "valid": false,
                    "ready": false,
                    "auto_fetch": false,
                    "error": format!("OSError: {}", truncate(&e.to_string(), 160)),
                });
            }
        };
        let err = validate_der_bytes(&data);
        let mut result = json!({
            "mode": "explicit",
            "path": path,
            "exists": true,
            "valid": err.is_none(),
            "ready": err.is_none(),
            "auto_fetch": false,
            "bytes": data.len(),
        });
        if let Some(e) = err {
            result["error"] = json!(e);
        }
        return result;
    }

    let cache_path = expanduser(state_dir).join("fps_cert.der");
    let path = cache_path.to_string_lossy().to_string();
    if cache_path.is_file() {
        let data = match std::fs::read(&cache_path) {
            Ok(b) => b,
            Err(e) => {
                return json!({
                    "mode": "cache",
                    "path": path,
                    "exists": true,
                    "valid": false,
                    "ready": false,
                    "auto_fetch": true,
                    "url": FPS_CERT_URL,
                    "error": format!("OSError: {}", truncate(&e.to_string(), 160)),
                });
            }
        };
        if !data.is_empty() {
            let err = validate_der_bytes(&data);
            let mut result = json!({
                "mode": "cache",
                "path": path,
                "exists": true,
                "valid": err.is_none(),
                "ready": err.is_none(),
                "auto_fetch": true,
                "url": FPS_CERT_URL,
                "bytes": data.len(),
            });
            if let Some(e) = err {
                result["error"] = json!(e);
            }
            return result;
        }
    }

    json!({
        "mode": "auto-fetch",
        "path": path,
        "exists": cache_path.is_file(),
        "valid": false,
        "ready": true,
        "auto_fetch": true,
        "url": FPS_CERT_URL,
    })
}

/// 检查 device.json / session.json / fps_cert.der 的就绪（hiro `inspect_state_readiness`）。
pub fn inspect_state_readiness(state_dir: &str, cert_path: Option<&str>) -> Value {
    let base = expanduser(state_dir);
    let device = inspect_device_state(state_dir);
    let session = inspect_session_state(state_dir);
    let cert = inspect_cert_state(state_dir, cert_path);
    let ready = device["store_ready"] == Value::Bool(true)
        && session["ready"] == Value::Bool(true)
        && cert["ready"] == Value::Bool(true);
    json!({
        "state_dir": base.to_string_lossy(),
        "device": device,
        "session": session,
        "fps_cert": cert,
        "ready": ready,
    })
}

/// 构建完整的本地能力与状态就绪报告（hiro `build_doctor_report` 的 reprised 适配）：
/// 状态就绪 + device/login 能力信息。全离线。
pub fn build_doctor_report(state_dir: &str, cert_path: Option<&str>) -> Value {
    let state = inspect_state_readiness(state_dir, cert_path);
    json!({
        "login": {
            "session_output": "session.json",
            "flows": ["store-password"],
            "deprecated_flows": ["gsa-pet"],
            "two_factor": ["trusted-device"],
            "platforms": ["android"],
        },
        "device": {
            "commands": ["import", "list", "show", "verify", "export", "remove"],
            "pending": ["new", "slots", "unbind"],
            "formats": ["hiro", "reference"],
        },
        "state": state,
    })
}

/// 探测远程端点可达性（hiro `probe_endpoints`）：对每个端点做 GET（ureq 内部完成
/// TLS 握手与证书校验），记录 url/tls/status/bytes/ok 与错误。只读、无需会话。
///
/// 与 hiro 差异：hiro 先做独立 `tls_report`（裸 TLS 握手、取版本号）再 HTTP GET；
/// reprised 用 ureq，TLS 内含于 GET、不单独报告版本号——拿到 HTTP 响应即视为 TLS
/// 校验通过（`tls.verified=true`），失败则记 `tls.error`。
pub fn probe_endpoints(http: &dyn HttpGet) -> Value {
    let amp_web = format!("https://{STORE_HOST}");
    let checks: [(&str, std::borrow::Cow<'_, str>); 5] = [
        ("bag", STORE_BAG_URL.into()),
        ("gsa_lookup", GSA_LOOKUP.into()),
        ("amp_web", amp_web.as_str().into()),
        ("play", PLAY_HOST.into()),
        ("fps_cert", FPS_CERT_URL.into()),
    ];
    let mut report = serde_json::Map::new();
    for (name, url) in checks {
        report.insert(name.to_owned(), probe_one_endpoint(http, url.as_ref()));
    }
    Value::Object(report)
}

/// `doctor --net` 便捷入口：构建默认 [`UreqClient`] 再探测
/// （hiro `build_doctor_report` 会并入 `probe_endpoints` 结果）。
pub fn probe_net() -> Value {
    probe_endpoints(&UreqClient::new())
}

fn probe_one_endpoint(http: &dyn HttpGet, url: &str) -> Value {
    let mut headers = BTreeMap::new();
    headers.insert("User-Agent".to_owned(), CONTROL_AGENT.to_owned());
    let mut entry = serde_json::Map::new();
    entry.insert("url".to_owned(), Value::String(url.to_owned()));
    match http.get(url, &headers, None) {
        Ok(response) => {
            entry.insert("tls".to_owned(), json!({ "verified": true }));
            entry.insert("status".to_owned(), json!(response.status));
            entry.insert("bytes".to_owned(), json!(response.body.len() as u64));
            entry.insert(
                "ok".to_owned(),
                Value::Bool(response.status >= 200 && response.status < 300),
            );
        }
        Err(error) => {
            let clipped: String = error.to_string().chars().take(160).collect();
            entry.insert(
                "tls".to_owned(),
                json!({ "verified": false, "error": clipped }),
            );
            entry.insert("status".to_owned(), Value::Null);
            entry.insert("ok".to_owned(), Value::Bool(false));
            entry.insert("error".to_owned(), Value::String(clipped));
        }
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "reprise_doctor_{}_{}_{}",
            std::process::id(),
            n,
            tag
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validate_der_bytes_accepts_minimal_sequence() {
        // 单个 SEQUENCE：0x30 0x03 + 3 字节内容。
        let data = [0x30, 0x03, 0x01, 0x02, 0x03];
        assert_eq!(validate_der_bytes(&data), None);
    }

    #[test]
    fn validate_der_bytes_rejects_empty() {
        assert_eq!(
            validate_der_bytes(&[]),
            Some("certificate payload is empty".to_owned())
        );
    }

    #[test]
    fn validate_der_bytes_rejects_missing_tag() {
        let data = [0x00, 0x01, 0x02];
        assert!(validate_der_bytes(&data).unwrap().contains("SEQUENCE tag"));
    }

    #[test]
    fn validate_der_bytes_rejects_length_mismatch() {
        // SEQUENCE 声明 10 字节内容但只给了 2 字节。
        let data = [0x30, 0x0A, 0x01, 0x02];
        assert!(validate_der_bytes(&data).unwrap().contains("DER length mismatch"));
    }

    #[test]
    fn validate_der_bytes_rejects_indefinite_length() {
        let data = [0x30, 0x80, 0x00, 0x00];
        assert!(validate_der_bytes(&data).unwrap().contains("indefinite-length"));
    }

    #[test]
    fn inspect_device_state_missing() {
        let dir = temp_dir("device-missing");
        let result = inspect_device_state(&dir.to_string_lossy());
        assert_eq!(result["exists"], false);
        assert_eq!(result["valid"], false);
        assert_eq!(result["store_ready"], false);
    }

    #[test]
    fn inspect_session_state_missing() {
        let dir = temp_dir("session-missing");
        let result = inspect_session_state(&dir.to_string_lossy());
        assert_eq!(result["exists"], false);
        assert_eq!(result["ready"], false);
    }

    #[test]
    fn inspect_cert_state_auto_fetch_when_no_cache() {
        let dir = temp_dir("cert-autofetch");
        let result = inspect_cert_state(&dir.to_string_lossy(), None);
        assert_eq!(result["mode"], "auto-fetch");
        assert_eq!(result["ready"], true);
        assert_eq!(result["auto_fetch"], true);
    }

    #[test]
    fn inspect_cert_state_explicit_missing() {
        let dir = temp_dir("cert-explicit-missing");
        let missing = dir.join("nope.der");
        let result =
            inspect_cert_state(&dir.to_string_lossy(), Some(&missing.to_string_lossy()));
        assert_eq!(result["mode"], "explicit");
        assert_eq!(result["exists"], false);
        assert_eq!(result["ready"], false);
    }

    #[test]
    fn inspect_cert_state_cache_valid_der() {
        let dir = temp_dir("cert-cache-valid");
        fs::write(dir.join("fps_cert.der"), [0x30, 0x03, 0x01, 0x02, 0x03]).unwrap();
        let result = inspect_cert_state(&dir.to_string_lossy(), None);
        assert_eq!(result["mode"], "cache");
        assert_eq!(result["valid"], true);
        assert_eq!(result["ready"], true);
    }

    #[test]
    fn inspect_state_readiness_empty_state_not_ready() {
        let dir = temp_dir("readiness-empty");
        let result = inspect_state_readiness(&dir.to_string_lossy(), None);
        // 无 device/session → 未就绪（cert 可 auto-fetch 但 device/session 为 false）。
        assert_eq!(result["ready"], false);
        assert_eq!(result["device"]["exists"], false);
        assert_eq!(result["session"]["exists"], false);
    }

    #[test]
    fn build_doctor_report_has_sections() {
        let dir = temp_dir("report");
        let report = build_doctor_report(&dir.to_string_lossy(), None);
        assert!(report["state"].is_object());
        assert_eq!(report["login"]["session_output"], "session.json");
        assert!(report["device"]["commands"].is_array());
    }
}