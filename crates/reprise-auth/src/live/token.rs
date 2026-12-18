//! AMP token exchange, media-user tokens, playlist helpers, and CKC request.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde_json::{json, Map, Value};

use reprise_crypto::ckc::{parse_ckc, unwrap_ckc};
use reprise_crypto::generator::{self, SpcRequest};
use reprise_crypto::m3u8::{parse_master, parse_media, parse_range, MediaPlaylist};
use reprise_net::http::{HttpError, HttpGet, HttpPost, HttpResponse};
use reprise_net::pipeline::join_media_url;
use reprise_net::tokens::scrape_developer_token;
use reprise_net::urls::validate_quality;

use crate::profile::decode_document;
use crate::store::{StoreClient, StoreSession};
use crate::{Error, Result};

pub const PLAY_HOST: &str = "https://play.itunes.apple.com";
pub const FPS_URL: &str = "https://play.itunes.apple.com/WebObjects/MZPlay.woa/music/fps";
pub const FPS_CERT_URL: &str = "https://s.mzstatic.com/skdtool_2021_certbundle.bin";
pub const WEBPLAYBACK_URL: &str =
    "https://play.music.apple.com/WebObjects/MZPlay.woa/wa/webPlayback";
pub const AMP_TOKEN_URL: &str =
    "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/createMusicToken";
pub const AMP_API_HOST: &str = "https://amp-api.music.apple.com";
pub const CLIENT_ID: &str = "musicAndroid";
pub const BUNDLE_ID: &str = "com.apple.android.music";
pub const BUNDLE_VERSION: &str = "Music/6.0 Android/14 model/Pixel 8 build/1447 (dt:66)";
pub const DEFAULT_API_TOKEN_SIGNED_HEADERS: [&str; 5] = [
    "x-apple-store-front",
    "x-apple-client-application",
    "x-request-timestamp",
    "x-apple-amd-m",
    "x-dsid",
];
pub const DEFAULT_API_TOKEN_SIGNED_FIELDS: [&str; 1] = ["clientId"];
pub const DEFAULT_TOKEN_EXPIRY_SKEW: f64 = 300.0;
pub const SF_API_TOKEN_BASE_URL: &str = "https://sf-api-token-service.itunes.apple.com/apiToken";

#[derive(Debug, Clone, PartialEq)]
pub struct AmpTokens {
    pub api_token: String,
    pub media_user_token: String,
    pub api_token_expires_at: Option<f64>,
    pub acquired_at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMaterial {
    pub key: [u8; 16],
    pub iv: [u8; 16],
    pub key_uri: String,
    pub ckc_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPlaylistInfo {
    pub playlist_duration_ms: Option<i64>,
    pub expected_ranged_bytes: Option<i64>,
    pub segment_count: usize,
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn parse_jwt_exp(token: Option<&str>) -> Option<f64> {
    let token = token?;
    if token.matches('.').count() != 2 {
        return None;
    }
    let payload_b64 = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64.trim_end_matches('=')).ok()?;
    let document: Value = serde_json::from_slice(&decoded).ok()?;
    let exp = document.as_object()?.get("exp")?;
    if exp.is_boolean() {
        return None;
    }
    let value = exp.as_f64()?;
    if value > 0.0 {
        Some(value)
    } else {
        None
    }
}

pub fn is_api_token_fresh(
    token: Option<&str>,
    expires_at: Option<f64>,
    now: Option<f64>,
    skew: f64,
) -> bool {
    let Some(token) = token else {
        return false;
    };
    if token.trim().is_empty() {
        return false;
    }
    let exp = match expires_at {
        Some(value) if value.is_finite() => Some(value),
        _ => parse_jwt_exp(Some(token)),
    };
    let Some(exp) = exp else {
        return true;
    };
    let current = now.unwrap_or_else(unix_now);
    exp > current + skew
}

pub(crate) fn percent_decode(text: &str) -> String {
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
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    out.push(value);
                    index += 3;
                } else {
                    out.push(b'%');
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

pub(crate) fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((percent_decode(key), percent_decode(value)))
        })
        .collect()
}

fn url_path(url: &str) -> &str {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let after_scheme = without_query
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(without_query);
    match after_scheme.find('/') {
        Some(index) => &after_scheme[index..],
        None => "",
    }
}

fn signed_actions_spec<'a>(
    bag: Option<&'a Value>,
    url: &str,
    section: &str,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let path = url_path(url);
    let last_component = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|component| !component.is_empty())
        .unwrap_or(section);
    if let Some(section_value) = bag
        .and_then(|bag| bag.get("signed-actions"))
        .and_then(|signed| signed.get(section))
        .and_then(|section| section.get(last_component))
        .and_then(Value::as_object)
    {
        let headers = section_value
            .get("headers")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
            });
        let fields = section_value
            .get("fields")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
            });
        if let (Some(headers), Some(fields)) = (headers, fields) {
            return (headers, fields);
        }
    }
    (
        DEFAULT_API_TOKEN_SIGNED_HEADERS.to_vec(),
        DEFAULT_API_TOKEN_SIGNED_FIELDS.to_vec(),
    )
}

/// Build the SAP/Mescal signed-actions payload for apiToken requests.
pub fn build_signed_actions_payload(
    bag: Option<&Value>,
    url: &str,
    headers: &BTreeMap<String, String>,
    section: &str,
) -> Vec<u8> {
    let (spec_headers, spec_fields) = signed_actions_spec(bag, url, section);
    let mut lower_headers: BTreeMap<String, String> = BTreeMap::new();
    for (key, value) in headers {
        lower_headers.insert(key.to_lowercase(), value.clone());
    }
    let query_values = parse_query(url.split_once('?').map(|(_, query)| {
        query.split('#').next().unwrap_or(query)
    }).unwrap_or(""));
    let mut parts = String::new();
    for header_name in spec_headers {
        if let Some(value) = lower_headers.get(&header_name.to_lowercase()) {
            parts.push_str(value.trim());
        }
    }
    for field_name in spec_fields {
        if let Some((_, value)) = query_values
            .iter()
            .find(|(key, _)| key == field_name)
        {
            parts.push_str(value);
        }
    }
    parts.into_bytes()
}

fn resolve_bag<H: HttpGet + HttpPost>(client: &mut StoreClient<H>) -> Option<Value> {
    if let Some(bag) = &client.bag {
        return Some(bag.clone());
    }
    client.load_bag(None).ok()
}

/// Parse an AMP token endpoint reply as JSON or XML plist.
pub fn decode_amp_reply(body: &[u8]) -> Result<Map<String, Value>> {
    let document = decode_document(body)
        .map_err(|_| Error::new("createAmpToken returned an unreadable body"))?;
    match document {
        Value::Object(map) => Ok(map),
        _ => Err(Error::new("createAmpToken returned an unexpected document")),
    }
}

/// Extract the issued token string from a decoded AMP token response dictionary.
pub fn media_token(document: &Map<String, Value>) -> Result<String> {
    if let Some(Value::String(value)) = document.get("token") {
        if !value.is_empty() {
            return Ok(value.clone());
        }
    }
    for (key, item) in document {
        if key.ends_with("_token") {
            if let Value::String(value) = item {
                if !value.is_empty() {
                    return Ok(value.clone());
                }
            }
        }
    }
    let customer_message = document
        .get("customerMessage")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let failure = document
        .get("failureType")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    if customer_message.is_some() || failure.is_some() {
        return Err(Error::new(format!(
            "createAmpToken refused (failure={}, message={})",
            failure.unwrap_or("-"),
            customer_message.unwrap_or("-")
        )));
    }
    Err(Error::new("createAmpToken returned no token"))
}

/// Request a signed AMP developer `apiToken` via `StoreClient`.
pub fn exchange_api_token<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    client_id: &str,
    version: u32,
    bag: Option<&Value>,
) -> Result<String> {
    let resolved_bag = match bag {
        Some(bag) => Some(bag.clone()),
        None => resolve_bag(client),
    };
    let base_url = resolved_bag
        .as_ref()
        .and_then(|bag| bag.get("sf-api-token-service-url"))
        .and_then(Value::as_str)
        .unwrap_or(SF_API_TOKEN_BASE_URL)
        .to_owned();
    let url = format!("{base_url}?clientId={client_id}&version={version}");
    let mut req_headers = BTreeMap::new();
    req_headers.insert("Accept".to_owned(), "*/*".to_owned());
    let mut sign_headers = BTreeMap::new();
    if !session.storefront.is_empty() {
        sign_headers.insert(
            "X-Apple-Store-Front".to_owned(),
            session.storefront.clone(),
        );
    }
    if !client.machine_id_header.is_empty() {
        sign_headers.insert(
            "X-Apple-AMD-M".to_owned(),
            client.machine_id_header.clone(),
        );
    }
    let dsid = session.dsid();
    if !dsid.is_empty() {
        sign_headers.insert("X-Dsid".to_owned(), dsid);
    }
    let sign_data = build_signed_actions_payload(
        resolved_bag.as_ref(),
        &url,
        &sign_headers,
        "apiToken",
    );
    let response = client
        .request(
            session,
            &url,
            b"",
            "GET",
            Some(&req_headers),
            Some(&sign_data),
            true,
        )
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!("apiToken HTTP {}", response.status)));
    }
    let document: Value =
        serde_json::from_slice(&response.body).unwrap_or_else(|_| Value::Object(Map::new()));
    let value = document.get("token").and_then(Value::as_str);
    match value {
        Some(value) if !value.is_empty() => Ok(value.to_owned()),
        _ => Err(Error::new("apiToken returned no token")),
    }
}

/// Exchange a developer `assertion` for a `media-user-token` via `StoreClient`.
pub fn exchange_media_user_token<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    assertion: &str,
    seconds: f64,
    bundle_id: &str,
    bundle_version: &str,
    bag: Option<&Value>,
) -> Result<String> {
    let resolved_bag = match bag {
        Some(bag) => Some(bag.clone()),
        None => resolve_bag(client),
    };
    let url = resolved_bag
        .as_ref()
        .and_then(|bag| bag.get("createMusicToken"))
        .and_then(Value::as_str)
        .unwrap_or(AMP_TOKEN_URL)
        .to_owned();
    let body = serde_json::to_vec(&json!({
        "guid": session.guid,
        "assertion": assertion,
        "tcc-acceptance-date": format!("{}", (seconds * 1000.0) as i64),
    }))
    .map_err(|error| Error::new(error.to_string()))?;
    let mut headers = BTreeMap::new();
    headers.insert(
        "Content-Type".to_owned(),
        "application/json; charset=UTF-8".to_owned(),
    );
    headers.insert(
        "X-Apple-Requesting-Bundle-Id".to_owned(),
        bundle_id.to_owned(),
    );
    headers.insert(
        "X-Apple-Requesting-Bundle-Version".to_owned(),
        bundle_version.to_owned(),
    );
    headers.insert("Accept".to_owned(), "application/json".to_owned());
    let response = client
        .request(session, &url, &body, "POST", Some(&headers), None, false)
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "createAmpToken HTTP {}",
            response.status
        )));
    }
    let document = decode_amp_reply(&response.body)?;
    media_token(&document)
}

/// Request a `media-user-token` using default bundle constants and `developer_token`.
pub fn request_media_user_token<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    developer_token: &str,
    seconds: f64,
) -> Result<String> {
    exchange_media_user_token(
        client,
        session,
        developer_token,
        seconds,
        BUNDLE_ID,
        BUNDLE_VERSION,
        None,
    )
}

/// Request an AMP developer API token using the default client identifier.
pub fn request_api_token<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    version: u32,
) -> Result<String> {
    exchange_api_token(client, session, CLIENT_ID, version, None)
}

/// Obtain a developer token via signed `apiToken` exchange, falling back to web scraping.
pub fn request_developer_token<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
) -> Result<String> {
    match request_api_token(client, session, 1) {
        Ok(token) => Ok(token),
        Err(_) => scrape_developer_token(&client.http).map_err(|error| Error::new(error.to_string())),
    }
}

/// Acquire both the AMP developer API token and media-user token in sequence.
pub fn acquire_amp_tokens<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    seconds: Option<f64>,
    client_id: &str,
    version: u32,
    bundle_id: &str,
    bundle_version: &str,
) -> Result<AmpTokens> {
    let now = seconds.unwrap_or_else(unix_now);
    let bag = resolve_bag(client);
    let api_token = exchange_api_token(client, session, client_id, version, bag.as_ref())?;
    let media_user_token = exchange_media_user_token(
        client,
        session,
        &api_token,
        now,
        bundle_id,
        bundle_version,
        bag.as_ref(),
    )?;
    Ok(AmpTokens {
        api_token_expires_at: parse_jwt_exp(Some(&api_token)),
        api_token,
        media_user_token,
        acquired_at: Some(now),
    })
}

/// Request the HLS master playlist URL for `adam_id` from the playback endpoint.
pub fn request_master_playlist<H: HttpPost>(
    http: &H,
    developer_token: &str,
    media_user_token: &str,
    adam_id: &str,
    user_agent: &str,
) -> Result<String> {
    let body = serde_json::to_vec(&json!({"salableAdamId": adam_id}))
        .map_err(|error| Error::new(error.to_string()))?;
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_owned(),
        format!("Bearer {developer_token}"),
    );
    headers.insert("media-user-token".to_owned(), media_user_token.to_owned());
    headers.insert("Content-Type".to_owned(), "application/json".to_owned());
    headers.insert("Origin".to_owned(), "https://music.apple.com".to_owned());
    headers.insert("User-Agent".to_owned(), user_agent.to_owned());
    let response = http
        .post(WEBPLAYBACK_URL, &headers, &body)
        .map_err(|error: HttpError| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "webPlayback HTTP {}",
            response.status
        )));
    }
    let document: Value = serde_json::from_slice(&response.body)
        .map_err(|error| Error::new(format!("invalid webPlayback response: {error}")))?;
    let data = document
        .get("data")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| Error::new("webPlayback returned no items"))?;
    let attributes = data[0]
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(Value::String(hls)) = attributes.get("hls") {
        if !hls.is_empty() {
            return Ok(hls.clone());
        }
    }
    if let Some(assets) = attributes.get("assets").and_then(Value::as_array) {
        for asset in assets {
            if asset.get("flavor").and_then(Value::as_str) == Some("28:ctrp256") {
                if let Some(Value::String(url)) = asset.get("URL") {
                    if !url.is_empty() {
                        return Ok(url.clone());
                    }
                }
            }
        }
    }
    Err(Error::new(
        "webPlayback returned neither hls nor a known asset flavor",
    ))
}

/// Fetch `master_url` and select the variant matching `quality` and `alac_max`.
pub fn select_variant<H: HttpGet>(
    http: &H,
    master_url: &str,
    quality: &str,
    headers: Option<&BTreeMap<String, String>>,
    alac_max: u32,
) -> Result<(reprise_crypto::m3u8::Variant, String)> {
    let quality = validate_quality(quality).map_err(|error| Error::new(error.to_string()))?;
    let empty = BTreeMap::new();
    let headers = headers.unwrap_or(&empty);
    let response = http
        .get(master_url, headers, None)
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "master playlist HTTP {}",
            response.status
        )));
    }
    let text = String::from_utf8_lossy(&response.body);
    let master = parse_master(&text).map_err(|error| Error::new(error.to_string()))?;
    let variant = master
        .by_quality_capped(&quality, alac_max)
        .map_err(|error| Error::new(error.to_string()))?
        .ok_or_else(|| Error::new(format!("no variant matches the requested quality: {quality}")))?;
    let url = join_media_url(master_url, &variant.uri);
    Ok((variant.clone(), url))
}

/// Sum `#EXTINF` durations in an HLS media playlist, returning milliseconds or None.
pub fn parse_media_playlist_duration_ms(text: &str) -> Option<i64> {
    let mut total_sec = 0.0f64;
    let mut found = false;
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix("#EXTINF:") else {
            continue;
        };
        let rest = rest.trim_start();
        let mut end = 0;
        let bytes = rest.as_bytes();
        while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
            end += 1;
        }
        if end == 0 {
            continue;
        }
        let Ok(value) = rest[..end].parse::<f64>() else {
            continue;
        };
        if value >= 0.0 {
            total_sec += value;
            found = true;
        }
    }
    if !found {
        return None;
    }
    Some((total_sec * 1000.0).round() as i64)
}

/// Fetch and parse an HLS media playlist along with declared duration and range size info.
pub fn fetch_media_playlist_with_info<H: HttpGet>(
    http: &H,
    variant_url: &str,
    headers: Option<&BTreeMap<String, String>>,
) -> Result<(MediaPlaylist, MediaPlaylistInfo)> {
    let empty = BTreeMap::new();
    let headers = headers.unwrap_or(&empty);
    let response = http
        .get(variant_url, headers, None)
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "media playlist HTTP {}",
            response.status
        )));
    }
    let text = String::from_utf8_lossy(&response.body);
    let media = parse_media(&text).map_err(|error| Error::new(error.to_string()))?;
    let playlist_duration_ms = parse_media_playlist_duration_ms(&text);
    let mut expected_ranged_bytes: Option<i64> = None;
    if !media.parts.is_empty() && media.parts.iter().all(|part| part.ranged()) {
        let mut total_len: i64 = media.parts.iter().map(|part| part.length).sum();
        if !media.map_range.is_empty() {
            if let Some((_, length)) = parse_range(&media.map_range) {
                total_len += length;
            }
        }
        if total_len > 0 {
            expected_ranged_bytes = Some(total_len);
        }
    }
    let segment_count = if !media.parts.is_empty() {
        media.parts.len()
    } else {
        media.segments.len()
    };
    Ok((
        media,
        MediaPlaylistInfo {
            playlist_duration_ms,
            expected_ranged_bytes,
            segment_count,
        },
    ))
}

/// Fetch and parse the media playlist at `variant_url`.
pub fn fetch_media_playlist<H: HttpGet>(
    http: &H,
    variant_url: &str,
    headers: Option<&BTreeMap<String, String>>,
) -> Result<MediaPlaylist> {
    Ok(fetch_media_playlist_with_info(http, variant_url, headers)?.0)
}

/// Download the FairPlay Streaming certificate DER bytes.
pub fn fetch_fps_certificate<H: HttpGet>(
    http: &H,
    headers: Option<&BTreeMap<String, String>>,
) -> Result<Vec<u8>> {
    let empty = BTreeMap::new();
    let headers = headers.unwrap_or(&empty);
    let response = http
        .get(FPS_CERT_URL, headers, None)
        .map_err(|error| Error::new(error.to_string()))?;
    if response.status != 200 {
        return Err(Error::new(format!(
            "fps certificate HTTP {}",
            response.status
        )));
    }
    if response.body.is_empty() {
        return Err(Error::new("fps certificate response was empty"));
    }
    Ok(response.body)
}

/// Acquire and unwrap the FairPlay content key for `key_uri` and `adam_id`.
pub fn request_ckc<H: HttpGet + HttpPost>(
    client: &mut StoreClient<H>,
    session: &mut StoreSession,
    key_uri: &str,
    adam_id: &str,
    cert_der: &[u8],
    guid: &str,
    ckc: Option<&[u8]>,
) -> Result<KeyMaterial> {
    let parsed_adam: u64 = adam_id
        .trim()
        .parse()
        .map_err(|_| Error::new(format!("invalid adamId: {adam_id}")))?;
    let mut request = SpcRequest::new(cert_der.to_vec(), key_uri);
    request.adam_id = parsed_adam;
    let artifact = generator::generate(&request)?;
    let blob = match ckc {
        Some(blob) => blob.to_vec(),
        None => {
            let payload = json!({
                "guid": guid,
                "offline": "true",
                "adamId": adam_id.to_string(),
                "spc": BASE64_STANDARD.encode(&artifact.data),
                "keyUri": key_uri,
            });
            let body = serde_json::to_vec(&payload)
                .map_err(|error| Error::new(error.to_string()))?;
            let mut headers = BTreeMap::new();
            headers.insert("Content-Type".to_owned(), "application/json".to_owned());
            let response = client
                .request(session, FPS_URL, &body, "POST", Some(&headers), None, true)
                .map_err(|error| Error::new(error.to_string()))?;
            if response.status != 200 {
                return Err(Error::new(format!("fps HTTP {}", response.status)));
            }
            let reply: Value = serde_json::from_slice(&response.body)
                .map_err(|error| Error::new(format!("invalid fps response: {error}")))?;
            if let Some(status) = reply.get("status") {
                let status_value = status.as_i64().unwrap_or(-1);
                if status_value != 0 {
                    let code = reply
                        .get("errorCode")
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "-".to_owned());
                    return Err(Error::new(format!(
                        "fps rejected the SPC (status={status_value}, code={code})"
                    )));
                }
            }
            let encoded = reply
                .get("ckc")
                .and_then(Value::as_str)
                .filter(|encoded| !encoded.is_empty())
                .ok_or_else(|| Error::new("fps reply carried no CKC"))?;
            BASE64_STANDARD
                .decode(encoded)
                .map_err(|error| Error::new(error.to_string()))?
        }
    };
    let message = parse_ckc(&blob)?;
    let materials = &artifact.materials;
    let key = unwrap_ckc(
        &message,
        &materials.r1,
        &materials.anti_replay_seed,
        &materials.sk,
    )?;
    Ok(KeyMaterial {
        key: key.key,
        iv: key.iv,
        key_uri: key_uri.to_owned(),
        ckc_bytes: blob,
    })
}

#[allow(dead_code)]
fn _response_status(response: &HttpResponse) -> u16 {
    response.status
}
