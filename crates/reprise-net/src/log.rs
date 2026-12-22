//! Structured logging helpers, secret redaction, and user-facing formatting.
//!
//! Port of hiro/log.py (AGPL-3.0, reimplemented) without the Python loguru dependency.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, RwLock};

/// UI 日志 sink（GUI 日志页注册以接收日志行副本；CLI 不注册，保持纯 stderr）。
/// 结构化日志记录：交给注册的 sink（GUI 按级别着色/过滤用）。
#[derive(Debug, Clone)]
pub struct LogRecord {
    /// 本地时间 `HH:MM:SS`（记录产生时生成）。
    pub timestamp: String,
    pub level: Level,
    pub module: String,
    pub message: String,
}

type LogSink = Arc<dyn Fn(LogRecord) + Send + Sync>;

static SINKS: RwLock<Vec<LogSink>> = RwLock::new(Vec::new());

/// 注册一个日志 sink；每次 `Logger::log` 输出后会同步调用（已 redact 的行）。
pub fn add_log_sink(sink: LogSink) {
    SINKS.write().unwrap().push(sink);
}

pub const LOGGER_ROOT: &str = "reprise";
pub const REDACTED: &str = "<redacted>";

static LOG_LEVEL: AtomicU8 = AtomicU8::new(1);

fn is_sensitive_query_key(name: &str) -> bool {
    let lowered = name.trim().to_lowercase();
    if matches!(
        lowered.as_str(),
        "a" | "access_token"
            | "acl"
            | "adsid"
            | "auth"
            | "auth_token"
            | "authorization"
            | "bearer"
            | "ckc"
            | "code"
            | "cookie"
            | "cookies"
            | "credential"
            | "credentials"
            | "developer-token"
            | "developer_token"
            | "dsid"
            | "hdnea"
            | "hdnts"
            | "hmac"
            | "jwt"
            | "kbsync"
            | "key"
            | "media-user-token"
            | "media_user_token"
            | "otp"
            | "pass"
            | "passwd"
            | "password"
            | "password_token"
            | "passwordtoken"
            | "pet"
            | "sbsync"
            | "secret"
            | "session"
            | "session_id"
            | "sid"
            | "sig"
            | "signature"
            | "spc"
            | "spck"
            | "ticket"
            | "token"
            | "x-dsid"
    ) {
        return true;
    }
    [
        "token", "secret", "passwd", "password", "cookie", "dsid", "auth", "signature",
        "session", "credential", "ticket", "sbsync", "kbsync", "hmac",
    ]
    .iter()
    .any(|part| lowered.contains(part))
}

fn is_jwt_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

fn is_opaque_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'%' | b':' | b'-')
}

fn looks_like_opaque_secret(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let bytes = value.as_bytes();
    if contains_jwt(bytes) {
        return true;
    }
    let lower = value.to_lowercase();
    if lower.contains("hmac=") || lower.contains("exp=") {
        return true;
    }
    value.len() >= 32
        && bytes.iter().all(|byte| is_opaque_char(*byte))
        && bytes.iter().any(|byte| byte.is_ascii_alphabetic())
        && bytes.iter().any(|byte| byte.is_ascii_digit())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                if let (Some(high), Some(low)) = (hex_val(bytes[index + 1]), hex_val(bytes[index + 2])) {
                    out.push(high * 16 + low);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn urlencode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-' | b'~' | b'<' | b'>') {
            out.push(byte as char);
        } else if byte == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn split_url(url: &str) -> Option<(String, String, String, String, String)> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    let rest = &url[scheme_end + 3..];
    let mut authority_end = rest.len();
    for separator in ['/', '?', '#'] {
        if let Some(index) = rest.find(separator) {
            if index < authority_end {
                authority_end = index;
            }
        }
    }
    let netloc = &rest[..authority_end];
    if scheme.is_empty() || netloc.is_empty() {
        return None;
    }
    let remainder = &rest[authority_end..];
    let mut before_fragment = remainder;
    let mut fragment = "";
    if let Some(index) = remainder.find('#') {
        before_fragment = &remainder[..index];
        fragment = &remainder[index + 1..];
    }
    let (path, query) = match before_fragment.find('?') {
        Some(index) => (&before_fragment[..index], &before_fragment[index + 1..]),
        None => (before_fragment, ""),
    };
    Some((
        scheme.to_owned(),
        netloc.to_owned(),
        path.to_owned(),
        query.to_owned(),
        fragment.to_owned(),
    ))
}

/// Strip userinfo and redact sensitive query/path tokens from an HTTP(S) URL.
pub fn sanitize_url(url: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    let Some((scheme, netloc, path, query, fragment)) = split_url(url) else {
        return url.to_owned();
    };
    let netloc = if let Some(at) = netloc.rfind('@') {
        format!("{REDACTED}@{}", &netloc[at + 1..])
    } else {
        netloc
    };
    let mut cleaned_path = replace_jwt(&path);
    cleaned_path = replace_akamai(&cleaned_path);
    let cleaned_query = if query.is_empty() {
        String::new()
    } else {
        let mut pairs = Vec::new();
        for pair in query.split('&') {
            let (raw_key, raw_value) = match pair.find('=') {
                Some(index) => (&pair[..index], &pair[index + 1..]),
                None => (pair, ""),
            };
            let key = percent_decode(raw_key);
            let value = percent_decode(raw_value);
            let replaced = is_sensitive_query_key(&key) || looks_like_opaque_secret(&value);
            pairs.push(format!(
                "{}={}",
                urlencode_component(&key),
                if replaced {
                    urlencode_component(REDACTED)
                } else {
                    urlencode_component(&value)
                }
            ));
        }
        pairs.join("&")
    };
    let mut rebuilt = format!("{scheme}://{netloc}{cleaned_path}");
    if !cleaned_query.is_empty() {
        rebuilt.push('?');
        rebuilt.push_str(&cleaned_query);
    }
    if !fragment.is_empty() {
        rebuilt.push('#');
        rebuilt.push_str(REDACTED);
    }
    rebuilt
}

/// Mask a DSID so the full numeric/hex identifier never appears in logs.
pub fn mask_dsid(dsid: Option<&str>) -> String {
    let Some(raw) = dsid else {
        return String::new();
    };
    let text = raw.trim();
    if text.is_empty() {
        return String::new();
    }
    if text.starts_with("***") || text == REDACTED {
        return text.to_owned();
    }
    if text.chars().count() <= 4 {
        return REDACTED.to_owned();
    }
    let tail: String = text.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("***{tail}")
}

fn starts_with_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack[..needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == 0x1b && index + 1 < bytes.len() && bytes[index + 1] == b'[' {
            let mut cursor = index + 2;
            while cursor < bytes.len() && (bytes[cursor].is_ascii_digit() || bytes[cursor] == b';') {
                cursor += 1;
            }
            if cursor < bytes.len() && bytes[cursor] == b'm' {
                index = cursor + 1;
                continue;
            }
        }
        out.push(bytes[index] as char);
        index += 1;
    }
    out
}

fn contains_jwt(bytes: &[u8]) -> bool {
    find_jwt(bytes).is_some()
}

fn find_jwt(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index + 3 <= bytes.len() {
        if &bytes[index..index + 3] == b"eyJ" {
            let mut cursor = index + 3;
            let mut segments = 1;
            let mut valid = true;
            while cursor < bytes.len() && segments < 3 {
                let start = cursor;
                while cursor < bytes.len() && is_jwt_char(bytes[cursor]) {
                    cursor += 1;
                }
                if cursor - start < 8 {
                    valid = false;
                    break;
                }
                if cursor < bytes.len() && bytes[cursor] == b'.' {
                    cursor += 1;
                    segments += 1;
                    if segments == 2 {
                        if cursor + 3 > bytes.len() || &bytes[cursor..cursor + 3] != b"eyJ" {
                            valid = false;
                            break;
                        }
                        cursor += 3;
                    }
                } else {
                    valid = false;
                    break;
                }
            }
            if valid && segments == 3 {
                let before_ok = index == 0 || !is_jwt_char(bytes[index - 1]);
                let after_ok = cursor >= bytes.len() || !is_jwt_char(bytes[cursor]);
                if before_ok && after_ok {
                    return Some((index, cursor));
                }
            }
        }
        index += 1;
    }
    None
}

fn replace_jwt(text: &str) -> String {
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if let Some((start, end)) = find_jwt(&bytes[cursor..]) {
            let abs_start = cursor + start;
            out.push_str(&text[cursor..abs_start]);
            out.push_str(REDACTED);
            cursor = cursor + end;
        } else {
            out.push_str(&text[cursor..]);
            break;
        }
    }
    out
}

fn replace_akamai(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let mut matched_end = None;
        let remaining = &bytes[cursor..];
        if starts_with_ignore_case(remaining, b"hdnts=") || starts_with_ignore_case(remaining, b"hdnea=") {
            let mut end = cursor + 6;
            while end < bytes.len() {
                let byte = bytes[end];
                if byte.is_ascii_whitespace() || matches!(byte, b'&' | b';' | b'\'' | b'"') {
                    break;
                }
                end += 1;
            }
            matched_end = Some(end);
        } else if remaining.starts_with(b"~hmac=") {
            let mut end = cursor + 6;
            let start_hex = end;
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                end += 1;
            }
            if end - start_hex >= 16 {
                matched_end = Some(end);
            }
        }
        if let Some(end) = matched_end {
            out.push_str(REDACTED);
            cursor = end;
        } else {
            let ch = text[cursor..].chars().next().unwrap();
            out.push(ch);
            cursor += ch.len_utf8();
        }
    }
    out
}

fn replace_auth_schemes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let before_ok = cursor == 0 || !bytes[cursor - 1].is_ascii_alphanumeric();
        let remaining = &bytes[cursor..];
        let scheme_len = if starts_with_ignore_case(remaining, b"bearer") {
            6
        } else if starts_with_ignore_case(remaining, b"basic") {
            5
        } else {
            0
        };
        if scheme_len > 0 && before_ok {
            let mut after = cursor + scheme_len;
            if after < bytes.len() && bytes[after].is_ascii_alphanumeric() {
                // word continues: not the scheme token
            } else {
                let mut space = after;
                while space < bytes.len() && bytes[space].is_ascii_whitespace() {
                    space += 1;
                }
                if space > after {
                    let mut end = space;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || matches!(bytes[end], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
                    {
                        end += 1;
                    }
                    if end - space >= 8 {
                        out.push_str(&text[cursor..space]);
                        out.push_str(REDACTED);
                        cursor = end;
                        continue;
                    }
                }
            }
            after = cursor + scheme_len;
            let _ = after;
        }
        let ch = text[cursor..].chars().next().unwrap();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn replace_cookie_headers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let before_ok = cursor == 0 || !bytes[cursor - 1].is_ascii_alphanumeric();
        let remaining = &bytes[cursor..];
        let match_len = if starts_with_ignore_case(remaining, b"set-cookie") {
            Some(10)
        } else if starts_with_ignore_case(remaining, b"cookie") {
            Some(6)
        } else {
            None
        };
        if let Some(length) = match_len {
            if before_ok {
                let after_word = cursor + length;
                let mut sep = after_word;
                while sep < bytes.len() && bytes[sep].is_ascii_whitespace() {
                    sep += 1;
                }
                if sep < bytes.len() && (bytes[sep] == b':' || bytes[sep] == b'=') {
                    let mut line_end = sep + 1;
                    while line_end < bytes.len() && bytes[line_end] != b'\n' && bytes[line_end] != b'\r' {
                        line_end += 1;
                    }
                    out.push_str(&text[cursor..line_end.min(bytes.len())]);
                    // Replace just the value after the separator, keeping header prefix/separator.
                    let prefix_end = sep + 1;
                    out.truncate(out.len().saturating_sub(line_end - prefix_end));
                    out.push_str(REDACTED);
                    cursor = line_end;
                    continue;
                }
            }
        }
        let ch = text[cursor..].chars().next().unwrap();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn replace_urls(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if starts_with_ignore_case(&bytes[cursor..], b"https://")
            || starts_with_ignore_case(&bytes[cursor..], b"http://")
        {
            let mut end = cursor;
            while end < bytes.len() {
                let byte = bytes[end];
                if byte.is_ascii_whitespace() || matches!(byte, b'\'' | b'"' | b'<' | b'>' | b')' | b']') {
                    break;
                }
                end += 1;
            }
            let mut raw_end = end;
            let mut trailing = String::new();
            while raw_end > cursor && matches!(bytes[raw_end - 1], b'.' | b',' | b';') {
                raw_end -= 1;
                trailing.insert(0, bytes[raw_end] as char);
            }
            let raw = &text[cursor..raw_end];
            out.push_str(&sanitize_url(raw));
            out.push_str(&trailing);
            cursor = end;
            continue;
        }
        let ch = text[cursor..].chars().next().unwrap();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

fn key_matches_secret(key: &str) -> bool {
    let lowered = key.to_lowercase();
    let compact: String = lowered.chars().filter(|c| *c != '-' && *c != '_').collect();
    matches!(
        compact.as_str(),
        "passwordtoken"
            | "password"
            | "passwd"
            | "pwd"
            | "mediausertoken"
            | "developertoken"
            | "accesstoken"
            | "authtoken"
            | "sessiontoken"
            | "token"
            | "authorization"
            | "xdsid"
            | "adsid"
            | "dsid"
            | "pet"
            | "xactionsignature"
            | "xappleamd"
            | "xappleamdm"
            | "xappleimd"
            | "xappleimdm"
            | "sbsync"
            | "kbsync"
            | "spck"
            | "secret"
    )
}

fn replace_kv_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let start = cursor;
        let quote = if bytes[cursor] == b'"' || bytes[cursor] == b'\'' {
            Some(bytes[cursor])
        } else {
            None
        };
        let key_start = cursor + usize::from(quote.is_some());
        let mut key_end = key_start;
        while key_end < bytes.len()
            && (bytes[key_end].is_ascii_alphanumeric() || bytes[key_end] == b'_' || bytes[key_end] == b'-')
        {
            key_end += 1;
        }
        if key_end > key_start {
            let key = &text[key_start..key_end];
            let mut after = key_end;
            if let Some(q) = quote {
                if after < bytes.len() && bytes[after] == q {
                    after += 1;
                } else {
                    after = usize::MAX;
                }
            }
            if after < bytes.len() && key_matches_secret(key) {
                let mut sep_end = after;
                while sep_end < bytes.len() && bytes[sep_end].is_ascii_whitespace() {
                    sep_end += 1;
                }
                if sep_end < bytes.len() && (bytes[sep_end] == b'=' || bytes[sep_end] == b':') {
                    sep_end += 1;
                    while sep_end < bytes.len() && bytes[sep_end].is_ascii_whitespace() {
                        sep_end += 1;
                    }
                    let value_start = sep_end;
                    let mut value_end = value_start;
                    let mut closing = None;
                    if value_start < bytes.len() && (bytes[value_start] == b'"' || bytes[value_start] == b'\'') {
                        closing = Some(bytes[value_start]);
                        value_end += 1;
                        while value_end < bytes.len() && Some(bytes[value_end]) != closing {
                            value_end += 1;
                        }
                        if value_end < bytes.len() {
                            value_end += 1;
                        }
                    } else {
                        while value_end < bytes.len()
                            && !bytes[value_end].is_ascii_whitespace()
                            && !matches!(bytes[value_end], b',' | b';' | b'&' | b'}' | b')' | b']')
                        {
                            value_end += 1;
                        }
                    }
                    let raw_value = &text[value_start..value_end];
                    let unquoted = if raw_value.len() >= 2
                        && (raw_value.starts_with('"') && raw_value.ends_with('"')
                            || raw_value.starts_with('\'') && raw_value.ends_with('\''))
                    {
                        &raw_value[1..raw_value.len() - 1]
                    } else {
                        raw_value
                    };
                    let key_lower = key.to_lowercase();
                    let preserve = unquoted == REDACTED
                        || (matches!(key_lower.as_str(), "dsid" | "x-dsid" | "adsid")
                            && unquoted.starts_with("***"));
                    if preserve || raw_value.is_empty() {
                        out.push_str(&text[start..value_end]);
                    } else if let Some(q) = closing {
                        out.push_str(&text[start..value_start]);
                        out.push(q as char);
                        out.push_str(REDACTED);
                        if raw_value.ends_with(q as char) {
                            out.push(q as char);
                        }
                    } else {
                        out.push_str(&text[start..value_start]);
                        out.push_str(REDACTED);
                    }
                    cursor = value_end;
                    continue;
                }
            }
        }
        let ch = text[cursor..].chars().next().unwrap();
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

/// Redact credentials, cookies, tokens, sensitive URL params, and full DSIDs.
pub fn redact_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = replace_urls(text);
    out = replace_cookie_headers(&out);
    out = replace_auth_schemes(&out);
    out = replace_jwt(&out);
    out = replace_akamai(&out);
    replace_kv_secrets(&out)
}

/// Format a byte count into a compact human-readable string.
pub fn format_bytes(num_bytes: u64) -> String {
    let mut value = num_bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1024.0 || unit == "GiB" {
            if unit == "B" {
                return format!("{} B", value as u64);
            }
            return format!("{value:.2} {unit}");
        }
        value /= 1024.0;
    }
    format!("{num_bytes} B")
}

/// Format a consistent user-facing error message with cause and next step.
pub fn format_error(reason: &str, next_step: Option<&str>) -> String {
    let clean_reason = reason.trim().trim_end_matches('.');
    let Some(next) = next_step.map(str::trim).filter(|text| !text.is_empty()) else {
        return clean_reason.to_owned();
    };
    format!("{clean_reason}. Next: {next}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warning = 2,
    Error = 3,
    Critical = 4,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warning => "WARN",
            Level::Error => "ERROR",
            Level::Critical => "ERROR",
        }
    }
}

/// Configure the global stderr log level (`quiet` wins over `verbose`).
pub fn setup_logging(verbose: bool, quiet: bool) {
    let level = if quiet {
        3
    } else if verbose {
        0
    } else {
        1
    };
    LOG_LEVEL.store(level, Ordering::Relaxed);
}

pub fn log_level() -> u8 {
    LOG_LEVEL.load(Ordering::Relaxed)
}

/// 运行时调整最低日志级别（GUI 日志页的本次运行档位，不落盘）。
pub fn set_min_level(level: Level) {
    LOG_LEVEL.store(level as u8, Ordering::Relaxed);
}

fn format_local_time(at: std::time::SystemTime) -> String {
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let local = time::OffsetDateTime::from(at).to_offset(offset);
    format!(
        "{:02}:{:02}:{:02}",
        local.hour(),
        local.minute(),
        local.second()
    )
}

#[derive(Debug, Clone)]
pub struct Logger {
    pub name: String,
}

impl Logger {
    pub fn log(&self, level: Level, message: &str) {
        if (level as u8) < log_level() {
            return;
        }
        let redacted = redact_text(message);
        // 模块名 = 层级名去掉 root 前缀；root logger 不带模块段。
        let module = self
            .name
            .strip_prefix(&format!("{LOGGER_ROOT}."))
            .unwrap_or("")
            .to_owned();
        let mod_tag = if module.is_empty() {
            String::new()
        } else {
            format!("[{module}] ")
        };
        // 格式：[级别] [模块] 消息；stderr 纯文本不带色码。
        let line = format!("[{}] {mod_tag}{redacted}", level.as_str());
        eprintln!("{}", strip_ansi(&line));
        let timestamp = format_local_time(std::time::SystemTime::now());
        for sink in SINKS.read().unwrap().iter() {
            sink(LogRecord {
                timestamp: timestamp.clone(),
                level,
                module: module.clone(),
                message: redacted.clone(),
            });
        }
    }

    pub fn debug(&self, message: &str) {
        self.log(Level::Debug, message);
    }

    pub fn info(&self, message: &str) {
        self.log(Level::Info, message);
    }

    pub fn warning(&self, message: &str) {
        self.log(Level::Warning, message);
    }

    pub fn warn(&self, message: &str) {
        self.warning(message);
    }

    pub fn error(&self, message: &str) {
        self.log(Level::Error, message);
    }

    pub fn critical(&self, message: &str) {
        self.log(Level::Critical, message);
    }
}

/// Return a logger under the `reprise.*` namespace.
pub fn get_logger(name: &str) -> Logger {
    let full_name = if name == LOGGER_ROOT || name.starts_with(&format!("{LOGGER_ROOT}.")) {
        name.to_owned()
    } else {
        format!("{LOGGER_ROOT}.{name}")
    };
    Logger { name: full_name }
}

/// Print text to stdout.
pub fn print_stdout(text: &str) {
    println!("{text}");
}

/// Print pretty JSON to stdout.
pub fn print_json(payload: &serde_json::Value) {
    if let Ok(text) = serde_json::to_string_pretty(payload) {
        println!("{text}");
    }
}

/// Render the level string for custom sinks/tests.
pub fn level_label(level: Level) -> &'static str {
    level.as_str()
}
