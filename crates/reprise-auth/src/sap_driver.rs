//! High-level SAP session setup driver over an HTTP store bag.
//!
//! Rust port of hiro/auth/sap_driver.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use reprise_crypto::{Error, Result};

use crate::sap::{SapEntropy, SapSession};

pub const XP_REGISTER_URL: &str = "https://xp.apple.com/register";
pub const XP_REGISTER_TIMEOUT: f64 = 3.0;

/// Return the SAP content type for a platform name.
pub fn sap_content_type(platform: &str) -> Option<&'static str> {
    match platform {
        "android" => Some("application/x-apple-plist"),
        "macos" => Some("application/x-plist"),
        "windows" => Some("application/x-plist"),
        _ => None,
    }
}

fn json_to_plist(value: &serde_json::Value) -> Option<plist::Value> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(flag) => Some(plist::Value::Boolean(*flag)),
        serde_json::Value::Number(number) => {
            if let Some(n) = number.as_i64() {
                Some(plist::Value::Integer(n.into()))
            } else if let Some(n) = number.as_u64() {
                Some(plist::Value::Integer(n.into()))
            } else {
                number.as_f64().map(plist::Value::Real)
            }
        }
        serde_json::Value::String(text) => Some(plist::Value::String(text.clone())),
        serde_json::Value::Array(items) => Some(plist::Value::Array(
            items.iter().filter_map(json_to_plist).collect(),
        )),
        serde_json::Value::Object(map) => {
            let mut dict = plist::Dictionary::new();
            for (key, item) in map {
                if let Some(converted) = json_to_plist(item) {
                    dict.insert(key.clone(), converted);
                }
            }
            Some(plist::Value::Dictionary(dict))
        }
    }
}

fn decode_body(body: &[u8]) -> Result<plist::Value> {
    let trimmed = body
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|idx| &body[idx..])
        .unwrap_or(body);
    if trimmed.first() == Some(&b'{') || trimmed.first() == Some(&b'[') {
        let parsed: serde_json::Value = serde_json::from_slice(body)
            .map_err(|e| Error::new(format!("unreadable SAP response: {e}")))?;
        return json_to_plist(&parsed)
            .ok_or_else(|| Error::new("unreadable SAP response"));
    }
    plist::Value::from_reader(std::io::Cursor::new(body))
        .map_err(|e| Error::new(format!("unreadable SAP response: {e}")))
}

fn bytes_field(document: &plist::Value, key: &str) -> Result<Vec<u8>> {
    let dict = document
        .as_dictionary()
        .ok_or_else(|| Error::new("unreadable SAP response"))?;
    match dict.get(key) {
        Some(plist::Value::Data(data)) => Ok(data.clone()),
        Some(plist::Value::String(text)) => {
            let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
            let mut padded = compact;
            while padded.len() % 4 != 0 {
                padded.push('=');
            }
            BASE64_STANDARD
                .decode(padded.as_bytes())
                .map_err(|_| Error::new(format!("missing binary field: {key}")))
        }
        _ => Err(Error::new(format!("missing binary field: {key}"))),
    }
}

fn setup_body(request: &[u8]) -> Vec<u8> {
    let mut dict = plist::Dictionary::new();
    dict.insert(
        "sign-sap-setup-buffer".to_owned(),
        plist::Value::Data(request.to_vec()),
    );
    let mut out = Vec::new();
    plist::Value::Dictionary(dict)
        .to_writer_xml(&mut out)
        .expect("XML plist serialization into a Vec cannot fail");
    out
}

/// Fetch the SAP certificate, perform SAP setup exchange, and return a ready `SapSession`.
///
/// `http(method, url, body, headers)` returns `(status, body)`.
pub fn open_sap_session<F>(
    http: F,
    bag: &BTreeMap<String, String>,
    common_headers: &BTreeMap<String, String>,
    device_type: u32,
    entropy: Option<&SapEntropy>,
    platform: &str,
) -> Result<SapSession>
where
    F: Fn(&str, &str, &[u8], &BTreeMap<String, String>) -> Result<(u16, Vec<u8>)>,
{
    let content_type = sap_content_type(platform)
        .ok_or_else(|| Error::new(format!("unsupported SAP platform: {platform:?}")))?;
    let certificate_url = bag
        .get("sign-sap-setup-cert")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::new("bag is missing the SAP endpoints"))?;
    let setup_url = bag
        .get("sign-sap-setup")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::new("bag is missing the SAP endpoints"))?;
    if platform == "android" {
        let mut probe_headers = BTreeMap::new();
        probe_headers.insert(
            "User-Agent".to_owned(),
            common_headers.get("User-Agent").cloned().unwrap_or_default(),
        );
        let _ = http("GET", XP_REGISTER_URL, &[], &probe_headers);
    }
    let (cert_status, cert_body) = http("GET", certificate_url, &[], common_headers)?;
    if cert_status != 200 {
        return Err(Error::new(format!(
            "SAP certificate HTTP {cert_status}"
        )));
    }
    let certificate = bytes_field(
        &decode_body(&cert_body)?,
        "sign-sap-setup-cert",
    )?;
    let mut session = SapSession::new(&certificate, entropy, device_type)?;
    let body = setup_body(&session.request);
    let mut headers = common_headers.clone();
    headers.insert("Content-Type".to_owned(), content_type.to_owned());
    let (setup_status, setup_body) = http("POST", setup_url, &body, &headers)?;
    if setup_status != 200 {
        return Err(Error::new(format!("SAP setup HTTP {setup_status}")));
    }
    let reply = bytes_field(
        &decode_body(&setup_body)?,
        "sign-sap-setup-buffer",
    )?;
    session.finish(&reply)?;
    if !session.ready() {
        return Err(Error::new("SAP session did not become ready"));
    }
    Ok(session)
}
