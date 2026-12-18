//! Web player JavaScript asset discovery and developer JWT scraping helpers.
//!
//! Port of hiro/tokens.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::http::HttpGet;

pub const AMP_WEB: &str = "https://music.apple.com";

fn is_jwt_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

/// Locate the main player JS bundle path in the web app HTML.
pub fn parse_js_asset(html: &str) -> Result<String> {
    let bytes = html.as_bytes();
    let needle = b"/assets/index~";
    let mut start = 0;
    while let Some(offset) = find_subslice(&bytes[start..], needle) {
        let begin = start + offset;
        let after = begin + needle.len();
        let mut end = after;
        while end < bytes.len() && !matches!(bytes[end], b'"' | b'\'' | b' ') {
            end += 1;
        }
        let candidate = &bytes[begin..end];
        if let Some(js_end) = rfind_subslice(candidate, b".js") {
            let stop = js_end + 3;
            if stop > needle.len() {
                if let Ok(text) = std::str::from_utf8(&candidate[..stop]) {
                    return Ok(text.to_owned());
                }
            }
        }
        start = after;
    }
    Err(Error::new("no player asset found in the amp page"))
}

/// Extract the embedded developer JWT from player JavaScript source.
pub fn parse_developer_token(js: &str) -> Result<String> {
    let bytes = js.as_bytes();
    let mut search = 0;
    while let Some(pos) = find_subslice(&bytes[search..], b"eyJ") {
        let begin = search + pos;
        let mut idx = begin + 3;
        let mut ok = false;
        for segment in 0..3 {
            if segment > 0 {
                if idx >= bytes.len() || bytes[idx] != b'.' {
                    break;
                }
                idx += 1;
                if segment == 1 {
                    if !bytes[idx..].starts_with(b"eyJ") {
                        break;
                    }
                    idx += 3;
                }
            }
            while idx < bytes.len() && is_jwt_char(bytes[idx]) {
                idx += 1;
            }
            if idx == begin + 3 {
                break;
            }
            if segment == 2 {
                ok = true;
            }
        }
        if ok {
            if let Ok(token) = std::str::from_utf8(&bytes[begin..idx]) {
                return Ok(token.to_owned());
            }
        }
        search = begin + 1;
    }
    Err(Error::new("no developer token found in the player asset"))
}

/// Fetch the web player bundle and extract its public developer JWT.
pub fn scrape_developer_token<H: HttpGet>(client: &H) -> Result<String> {
    let page = client
        .get(AMP_WEB, &BTreeMap::new(), None)
        .map_err(|error| Error::new(error.to_string()))?;
    if page.status != 200 {
        return Err(Error::new(format!(
            "amp page request failed (status={})",
            page.status
        )));
    }
    let text = String::from_utf8_lossy(&page.body);
    let asset = parse_js_asset(&text)?;
    let bundle = client
        .get(&format!("{AMP_WEB}{asset}"), &BTreeMap::new(), None)
        .map_err(|error| Error::new(error.to_string()))?;
    if bundle.status != 200 {
        return Err(Error::new(format!(
            "player asset request failed (status={}, asset={asset})",
            bundle.status
        )));
    }
    parse_developer_token(&String::from_utf8_lossy(&bundle.body))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}
