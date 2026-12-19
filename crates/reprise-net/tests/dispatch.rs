use std::collections::BTreeMap;
use std::sync::Mutex;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use plist::Value;
use reprise_crypto::sbsync::{decrypt_sbsync, machine_id18_from_guid};
use reprise_net::dispatch::{
    build_dispatch_body, build_lease_body, diagnose_dispatch_document, dispatch_ckc,
    dispatch_document_with_sbsync, dispatch_hls_playlist_url, dispatch_playlist_url,
    format_dispatch_failure, is_amd_clock_retryable, key_bag, lease_renew, lease_start,
    lease_stop, request_lease_dispatch, request_sub_playback_dispatch, validate_lease_document,
    DispatchBodyOptions, LeaseRequestOptions, LeaseState, SbsyncIdentity, DISPATCH_URL,
    LEASE_ACTION_START, SYNC_TYPE_LEASE, SYNC_TYPE_TRACK,
};
use reprise_net::error::service_error_hint;
use reprise_net::http::{HttpError, HttpPost, HttpResponse};

struct MockPost {
    response: HttpResponse,
    calls: Mutex<Vec<(String, BTreeMap<String, String>, Vec<u8>)>>,
}

impl MockPost {
    fn new(status: u16, body: Vec<u8>) -> Self {
        Self {
            response: HttpResponse {
                status,
                body,
                headers: Vec::new(),
            },
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl HttpPost for MockPost {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        self.calls
            .lock()
            .unwrap()
            .push((url.to_owned(), headers.clone(), body.to_vec()));
        Ok(self.response.clone())
    }
}

fn dict(entries: Vec<(&str, Value)>) -> Value {
    let mut document = plist::Dictionary::new();
    for (key, value) in entries {
        document.insert(key.to_owned(), value);
    }
    Value::Dictionary(document)
}

fn plist_bytes(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    value.to_writer_xml(&mut out).unwrap();
    out
}

fn parse_plist(bytes: &[u8]) -> Value {
    Value::from_reader(std::io::Cursor::new(bytes)).unwrap()
}

fn dispatch_doc(song_list: Vec<Value>) -> Value {
    dict(vec![
        ("status", Value::Integer(0.into())),
        ("songList", Value::Array(song_list)),
    ])
}

#[test]
fn dispatch_body_carries_capture_fields_and_sync_blobs() {
    let body = build_dispatch_body("lead-guid", "6806126921", &DispatchBodyOptions::default());
    let Value::Dictionary(document) = parse_plist(&body) else {
        panic!("dispatch body is not a dictionary");
    };
    assert_eq!(
        document.get("guid").and_then(Value::as_string),
        Some("lead-guid")
    );
    assert_eq!(
        document.get("salableAdamId").and_then(Value::as_string),
        Some("6806126921")
    );
    assert_eq!(
        document.get("productType").and_then(Value::as_string),
        Some("S")
    );
    assert_eq!(
        document.get("pricingParameters").and_then(Value::as_string),
        Some("SUBS")
    );
    assert_eq!(document.get("price").and_then(Value::as_string), Some("0"));
    assert!(!document.contains_key("kbsync"));
    assert!(!document.contains_key("sbsync"));

    let body = build_dispatch_body(
        "g",
        "1",
        &DispatchBodyOptions {
            kbsync: &[1, 2],
            sbsync: "blob",
            ..DispatchBodyOptions::default()
        },
    );
    let Value::Dictionary(document) = parse_plist(&body) else {
        panic!("dispatch body is not a dictionary");
    };
    assert_eq!(document.get("kbsync").and_then(Value::as_data), Some(&[1u8, 2u8][..]));
    assert_eq!(document.get("sbsync").and_then(Value::as_string), Some("blob"));
}

#[test]
fn lease_body_shapes_and_validation() {
    let raw = build_lease_body("guid-1", "lease-start", "AAAA", None).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(doc["guid"], "guid-1");
    assert_eq!(doc["action"], "lease-start");
    assert_eq!(doc["sbsync"], "AAAA");
    assert!(doc.get("salableAdamId").is_none());

    let raw = build_lease_body("guid-1", "lease-renew", "BBBB", Some("6833400794")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(doc["salableAdamId"].as_i64(), Some(6833400794));
    assert!(doc["salableAdamId"].is_number());

    let raw = build_lease_body("guid-1", "lease-start", "", Some("abc")).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(doc["salableAdamId"], "abc");

    assert!(build_lease_body("guid-1", "   ", "", None).is_err());
}

#[test]
fn request_sub_playback_dispatch_posts_plist_and_errors() {
    let reply = dispatch_doc(vec![dict(vec![
        ("salableAdamId", Value::String("6806126921".into())),
        (
            "mp-hls-playlist-url",
            Value::String("https://x/y.m3u8".into()),
        ),
    ])]);
    let client = MockPost::new(200, plist_bytes(&reply));
    let document = request_sub_playback_dispatch(&client, "lead-guid", "6806126921", &[], "", true)
        .unwrap();
    {
        let calls = client.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (url, headers, body) = &calls[0];
        assert_eq!(url, DISPATCH_URL);
        assert_eq!(headers.get("Content-Type").map(String::as_str), Some("application/x-apple-plist"));
        assert_eq!(headers.get("Accept").map(String::as_str), Some("*/*"));
        let Value::Dictionary(request) = parse_plist(body) else {
            panic!("request body is not a dictionary");
        };
        assert_eq!(request.get("guid").and_then(Value::as_string), Some("lead-guid"));
    }
    assert_eq!(
        dispatch_playlist_url(&document).unwrap(),
        "https://x/y.m3u8"
    );

    let denied = request_sub_playback_dispatch(&MockPost::new(403, Vec::new()), "g", "1", &[], "", true);
    assert!(denied.is_err());
    let unreadable = request_sub_playback_dispatch(&MockPost::new(200, b"not a plist".to_vec()), "g", "1", &[], "", true);
    assert!(unreadable.is_err());
    let empty_items = request_sub_playback_dispatch(
        &MockPost::new(200, plist_bytes(&dispatch_doc(Vec::new()))),
        "g",
        "1",
        &[],
        "",
        true,
    );
    assert!(empty_items.unwrap_err().to_string().contains("no items"));
    assert!(request_sub_playback_dispatch(
        &MockPost::new(200, plist_bytes(&dispatch_doc(Vec::new()))),
        "g",
        "1",
        &[],
        "",
        false,
    )
    .is_ok());
}

#[test]
fn request_lease_dispatch_parses_plist_and_json_and_errors() {
    let reply = dict(vec![("leaseDurationInSeconds", Value::Integer(900.into()))]);
    let client = MockPost::new(200, plist_bytes(&reply));
    let document = request_lease_dispatch(&client, "guid-1", LEASE_ACTION_START, "XYZ", None).unwrap();
    assert_eq!(
        document
            .as_dictionary()
            .unwrap()
            .get("leaseDurationInSeconds")
            .and_then(|v| v.as_signed_integer()),
        Some(900)
    );
    {
        let calls = client.calls.lock().unwrap();
        assert_eq!(calls[0].0, DISPATCH_URL);
        assert_eq!(
            calls[0].1.get("Content-Type").map(String::as_str),
            Some("application/json")
        );
        let body: serde_json::Value = serde_json::from_slice(&calls[0].2).unwrap();
        assert_eq!(body["guid"], "guid-1");
        assert_eq!(body["sbsync"], "XYZ");
    }

    let json_client = MockPost::new(200, b"{\"leaseDurationInSeconds\":600}".to_vec());
    let document = request_lease_dispatch(&json_client, "guid-1", "lease-renew", "", None).unwrap();
    assert_eq!(
        document
            .as_dictionary()
            .unwrap()
            .get("leaseDurationInSeconds")
            .and_then(|v| v.as_signed_integer()),
        Some(600)
    );

    let denied = request_lease_dispatch(&MockPost::new(401, b"denied".to_vec()), "g", LEASE_ACTION_START, "", None);
    assert!(denied.unwrap_err().to_string().contains("401"));
    let bad = request_lease_dispatch(
        &MockPost::new(200, b"not-valid-plist-or-json".to_vec()),
        "g",
        LEASE_ACTION_START,
        "",
        None,
    );
    assert!(bad.is_err());
}

#[test]
fn dispatch_url_and_ckc_extraction() {
    let hls = dispatch_doc(vec![dict(vec![(
        "hls-playlist-url",
        Value::String("https://h/p.m3u8".into()),
    )])]);
    assert_eq!(
        dispatch_hls_playlist_url(&hls).as_deref(),
        Some("https://h/p.m3u8")
    );
    assert_eq!(
        dispatch_playlist_url(&hls).unwrap(),
        "https://h/p.m3u8"
    );

    let asset = dispatch_doc(vec![dict(vec![(
        "assets",
        Value::Array(vec![dict(vec![(
            "URL",
            Value::String("https://a/x.m4a".into()),
        )])]),
    )])]);
    assert_eq!(
        dispatch_playlist_url(&asset).unwrap(),
        "https://a/x.m4a"
    );
    assert!(dispatch_hls_playlist_url(&asset).is_none());
    let empty = dispatch_doc(vec![dict(vec![])]);
    assert!(dispatch_hls_playlist_url(&empty).is_none());
    assert!(dispatch_playlist_url(&empty).is_err());

    let ckc_doc = dispatch_doc(vec![dict(vec![(
        "ckc",
        Value::String("YmxvYg==".into()),
    )])]);
    assert_eq!(dispatch_ckc(&ckc_doc).unwrap(), Some(b"blob".to_vec()));
    assert_eq!(dispatch_ckc(&empty).unwrap(), None);
    let bad_ckc = dispatch_doc(vec![dict(vec![(
        "ckc",
        Value::String("!!!".into()),
    )])]);
    assert!(dispatch_ckc(&bad_ckc).is_err());
}

#[test]
fn key_bag_supports_bytes_and_base64_string() {
    let raw_bag = b"\x00\x08keybag-payload".to_vec();
    let b64_bag = "AAhrZXliYWctcGF5bG9hZA==";
    let from_bytes = dict(vec![("subKeyBag", Value::Data(raw_bag.clone()))]);
    assert_eq!(key_bag(&from_bytes), Some(raw_bag.clone()));
    let from_string = dict(vec![("subKeyBag", Value::String(b64_bag.into()))]);
    assert_eq!(key_bag(&from_string), Some(raw_bag));
    let invalid = dict(vec![("subKeyBag", Value::String("!!!not-b64!!!".into()))]);
    assert_eq!(key_bag(&invalid), None);
    let nested = dispatch_doc(vec![dict(vec![(
        "sub-key-bag",
        Value::String(b64_bag.into()),
    )])]);
    assert_eq!(key_bag(&nested), Some(b"\x00\x08keybag-payload".to_vec()));
}

#[test]
fn dispatch_diagnostics_match_hiro() {
    let amd_doc = dict(vec![
        ("pings", Value::Array(Vec::new())),
        ("failureType", Value::String(String::new())),
        (
            "customerMessage",
            Value::String("AMD-Action:subPlaybackDispatch:SM".into()),
        ),
        ("m-allowed", Value::Boolean(false)),
        ("headers", Value::Dictionary(plist::Dictionary::new())),
        ("cookies", Value::Dictionary(plist::Dictionary::new())),
    ]);
    assert!(is_amd_clock_retryable(Some(&amd_doc)));
    let with_failure = dict(vec![
        ("pings", Value::Array(Vec::new())),
        ("failureType", Value::String("5002".into())),
        (
            "customerMessage",
            Value::String("AMD-Action:subPlaybackDispatch:SM".into()),
        ),
        ("m-allowed", Value::Boolean(false)),
    ]);
    assert!(!is_amd_clock_retryable(Some(&with_failure)));
    let allowed = dict(vec![
        ("failureType", Value::String(String::new())),
        (
            "customerMessage",
            Value::String("AMD-Action:subPlaybackDispatch:SM".into()),
        ),
        ("m-allowed", Value::Boolean(true)),
    ]);
    assert!(!is_amd_clock_retryable(Some(&allowed)));
    assert!(!is_amd_clock_retryable(Some(&dispatch_doc(vec![dict(vec![])]))));
    let other = dict(vec![(
        "customerMessage",
        Value::String("Other error".into()),
    )]);
    assert!(!is_amd_clock_retryable(Some(&other)));
    assert!(!is_amd_clock_retryable(None));

    let diag = diagnose_dispatch_document(Some(&amd_doc)).unwrap();
    assert_eq!(diag.m_allowed, Some(false));
    assert_eq!(
        diag.customer_message.as_deref(),
        Some("AMD-Action:subPlaybackDispatch:SM")
    );
    assert!(diag.hint.as_deref().unwrap().contains("AMD-Action:subPlaybackDispatch:SM"));

    let (message, detail) = format_dispatch_failure(Some(&amd_doc), "fallback");
    assert!(message.contains("subPlaybackDispatch rejected"), "{message}");
    assert!(message.contains("m-allowed=false"), "{message}");
    assert!(message.contains("AMD-Action:subPlaybackDispatch:SM"), "{message}");
    assert!(message.contains("Next:"), "{message}");
    assert_eq!(detail.m_allowed, Some(false));
    assert_eq!(
        detail.customer_message.as_deref(),
        Some("AMD-Action:subPlaybackDispatch:SM")
    );

    let dialog_doc = dict(vec![
        ("failureType", Value::String("5113".into())),
        (
            "customerMessage",
            Value::String("Subscription required".into()),
        ),
        (
            "dialog",
            dict(vec![
                ("message", Value::String("Not entitled".into())),
                ("explanation", Value::String("Region mismatch".into())),
            ]),
        ),
        ("songList", Value::Array(vec![dict(vec![])])),
    ]);
    let (message, detail) = format_dispatch_failure(Some(&dialog_doc), "fallback");
    assert!(message.contains("failureType=5113"), "{message}");
    assert!(message.contains("Subscription required"), "{message}");
    assert!(message.contains("Not entitled — Region mismatch"), "{message}");
    assert!(message.contains("[5113]"), "{message}");
    assert_eq!(detail.failure_type.as_deref(), Some("5113"));

    let (message, detail) =
        format_dispatch_failure(Some(&dispatch_doc(vec![dict(vec![])])), "subPlaybackDispatch returned no playlist URL");
    assert_eq!(message, "subPlaybackDispatch returned no playlist URL");
    assert_eq!(detail, Default::default());

    for code in [
        "AMD-Action:subPlaybackDispatch:SM",
        "5113",
        "3077",
        "3046",
        "3006",
    ] {
        let hint = service_error_hint(&[code]);
        assert!(hint.contains(&format!("[{code}]")), "{hint}");
        assert!(hint.contains("Next:"), "{hint}");
    }
}

#[test]
fn lease_document_validation_and_state_lifecycle() {
    let valid = dict(vec![
        ("leaseDurationInSeconds", Value::Integer(900.into())),
        ("offlineSlotAvailable", Value::Boolean(true)),
        (
            "subKeyBag",
            Value::Data(b"\x01\x02\x03".to_vec()),
        ),
    ]);
    let validated = validate_lease_document(&valid, LEASE_ACTION_START).unwrap();
    assert_eq!(validated.duration_seconds, 900);
    assert_eq!(validated.offline_slot_available, Some(true));
    assert_eq!(validated.sub_key_bag, Some(vec![1, 2, 3]));

    let rejected = dict(vec![
        ("failureType", Value::String("5113".into())),
        (
            "customerMessage",
            Value::String("Subscription required".into()),
        ),
    ]);
    let error = validate_lease_document(&rejected, LEASE_ACTION_START).unwrap_err();
    assert!(error.to_string().contains("subPlaybackDispatch lease-start rejected"), "{error}");
    assert!(error.to_string().contains("failureType=5113"), "{error}");
    assert!(error.to_string().contains("[5113]"), "{error}");

    let bad_duration = dict(vec![("leaseDurationInSeconds", Value::Integer(0.into()))]);
    assert!(validate_lease_document(&bad_duration, LEASE_ACTION_START)
        .unwrap_err()
        .to_string()
        .contains("no valid leaseDurationInSeconds"));
    let bool_duration = dict(vec![("leaseDurationInSeconds", Value::Boolean(true))]);
    assert!(validate_lease_document(&bool_duration, LEASE_ACTION_START).is_err());

    let lease = LeaseState {
        guid: "guid-1".into(),
        active: true,
        started_at: 1000.0,
        renewed_at: 1000.1234,
        duration_seconds: 900,
        expires_at: 1900.0,
        offline_slot_available: Some(false),
        renew_count: 2,
        stopped_at: None,
        stop_mode: None,
        sub_key_bag: Some(vec![1, 2]),
        sub_key_bag_bytes: 2,
        last_document: Some(valid),
    };
    assert!(!lease.needs_renew(Some(1800.0), 60.0));
    assert!(lease.needs_renew(Some(1840.0), 60.0));
    assert!(!lease.needs_renew(Some(1840.0), 5.0));
    let mut inactive = lease.clone();
    inactive.active = false;
    assert!(!inactive.needs_renew(Some(1899.0), 60.0));

    let summary = lease.to_summary();
    assert_eq!(summary.active, true);
    assert_eq!(summary.duration_seconds, 900);
    assert_eq!(summary.started_at, Some(1000.0));
    assert_eq!(summary.renewed_at, Some(1000.123));
    assert_eq!(summary.expires_at, Some(1900.0));
    assert_eq!(summary.stopped_at, None);
    assert_eq!(summary.renew_count, 2);
    assert_eq!(summary.offline_slot_available, Some(false));
    assert!(summary.has_sub_key_bag);
    assert_eq!(summary.sub_key_bag_bytes, 2);

    let stopped = lease_stop(Some(lease), Some(2000.0));
    assert!(!stopped.active);
    assert_eq!(stopped.expires_at, 0.0);
    assert_eq!(stopped.stopped_at, Some(2000.0));
    assert_eq!(stopped.stop_mode.as_deref(), Some("local"));
    assert!(stopped.sub_key_bag.is_none());
    assert!(stopped.last_document.is_none());
    assert_eq!(stopped.sub_key_bag_bytes, 2);

    let fresh_stop = lease_stop(None, Some(3000.5));
    assert_eq!(fresh_stop.guid, "");
    assert!(!fresh_stop.active);
    assert_eq!(fresh_stop.stopped_at, Some(3000.5));
    assert_eq!(fresh_stop.stop_mode.as_deref(), Some("local"));
    assert_eq!(fresh_stop.sub_key_bag_bytes, 0);
}

const LEASE_GUID: &str = "11223344556677889900aabbccddeeff1122.11223344556677.00000000000000.aabbccddeeff00.00000000000000.00000000000000";
const LEASE_DSID: u64 = 12345678901;

fn lease_profile_data() -> Vec<u8> {
    (0..60u16).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect()
}

fn lease_reply(duration: i64, with_bag: bool) -> Vec<u8> {
    let mut entries = vec![
        ("leaseDurationInSeconds", Value::Integer(duration.into())),
        ("offlineSlotAvailable", Value::Boolean(true)),
    ];
    if with_bag {
        entries.push((
            "subKeyBag",
            Value::String(BASE64_STANDARD.encode([1u8; 64])),
        ));
    }
    plist_bytes(&dict(entries))
}

fn request_json(call: &(String, BTreeMap<String, String>, Vec<u8>)) -> serde_json::Value {
    serde_json::from_slice(&call.2).unwrap()
}

fn assert_lease_sbsync(body: &serde_json::Value, profile_data: &[u8], sync_type: u32) {
    let encoded = body["sbsync"].as_str().expect("sbsync field");
    let packet = BASE64_STANDARD.decode(encoded).unwrap();
    assert_eq!(packet.len(), 708);
    let machine_id18 = machine_id18_from_guid(LEASE_GUID).unwrap();
    let decrypted = decrypt_sbsync(&packet, LEASE_DSID, &machine_id18).unwrap();
    assert!(decrypted.mac_ok && decrypted.header_ok);
    assert_eq!(decrypted.tlvs[0].val, sync_type.to_be_bytes());
    assert_eq!(decrypted.tlvs[1].val, LEASE_DSID.to_be_bytes());
    assert_eq!(decrypted.tlvs[6].val, profile_data);
}

#[test]
fn lease_start_posts_sbsync_and_builds_state() {
    let profile_data = lease_profile_data();
    let identity = SbsyncIdentity {
        profile_guid: LEASE_GUID,
        profile_data: &profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    let client = MockPost::new(200, lease_reply(900, true));
    let lease = lease_start(
        &client,
        &identity,
        &LeaseRequestOptions {
            now: Some(1000.0),
            ..LeaseRequestOptions::default()
        },
    )
    .unwrap();
    {
        let calls = client.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (url, headers, _) = &calls[0];
        assert_eq!(url, DISPATCH_URL);
        assert_eq!(headers.get("Content-Type").map(String::as_str), Some("application/json"));
        let body = request_json(&calls[0]);
        assert_eq!(body["guid"], LEASE_GUID);
        assert_eq!(body["action"], "lease-start");
        assert_lease_sbsync(&body, &profile_data, SYNC_TYPE_LEASE as u32);
    }
    assert!(lease.active);
    assert_eq!(lease.guid, LEASE_GUID);
    assert_eq!(lease.started_at, 1000.0);
    assert_eq!(lease.renewed_at, 1000.0);
    assert_eq!(lease.duration_seconds, 900);
    assert_eq!(lease.expires_at, 1900.0);
    assert_eq!(lease.offline_slot_available, Some(true));
    assert_eq!(lease.renew_count, 0);
    assert_eq!(lease.sub_key_bag, Some(vec![1u8; 64]));
    assert_eq!(lease.sub_key_bag_bytes, 64);
    assert!(lease.last_document.is_some());
    assert!(!lease.needs_renew(Some(1800.0), 60.0));
    assert!(lease.needs_renew(Some(1840.0), 60.0));
    let summary = lease.to_summary();
    assert!(summary.has_sub_key_bag);
    assert_eq!(summary.expires_at, Some(1900.0));
}

#[test]
fn lease_renew_updates_existing_and_creates_new_leases() {
    let profile_data = lease_profile_data();
    let identity = SbsyncIdentity {
        profile_guid: LEASE_GUID,
        profile_data: &profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    let existing = LeaseState {
        guid: "lease-guid".into(),
        active: false,
        started_at: 500.0,
        renewed_at: 500.0,
        duration_seconds: 300,
        expires_at: 800.0,
        offline_slot_available: Some(false),
        renew_count: 2,
        stopped_at: Some(700.0),
        stop_mode: Some("local".into()),
        sub_key_bag: Some(vec![9u8; 10]),
        sub_key_bag_bytes: 10,
        last_document: None,
    };
    let client = MockPost::new(200, lease_reply(600, false));
    let renewed = lease_renew(
        &client,
        &identity,
        Some(existing),
        Some("6833400794"),
        &LeaseRequestOptions {
            now: Some(1500.0),
            ..LeaseRequestOptions::default()
        },
    )
    .unwrap();
    {
        let calls = client.calls.lock().unwrap();
        let body = request_json(&calls[0]);
        assert_eq!(body["guid"], "lease-guid");
        assert_eq!(body["action"], "lease-renew");
        assert_eq!(body["salableAdamId"].as_i64(), Some(6833400794));
        assert_lease_sbsync(&body, &profile_data, SYNC_TYPE_LEASE as u32);
    }
    assert!(renewed.active);
    assert_eq!(renewed.guid, "lease-guid");
    assert_eq!(renewed.renewed_at, 1500.0);
    assert_eq!(renewed.duration_seconds, 600);
    assert_eq!(renewed.expires_at, 2100.0);
    assert_eq!(renewed.offline_slot_available, Some(true));
    assert_eq!(renewed.renew_count, 3);
    assert_eq!(renewed.stopped_at, None);
    assert_eq!(renewed.stop_mode, None);
    assert_eq!(renewed.sub_key_bag, Some(vec![9u8; 10]));
    assert_eq!(renewed.sub_key_bag_bytes, 10);
    assert!(renewed.last_document.is_some());

    let fresh_client = MockPost::new(200, lease_reply(300, true));
    let fresh = lease_renew(
        &fresh_client,
        &identity,
        None,
        None,
        &LeaseRequestOptions {
            now: Some(2000.0),
            ..LeaseRequestOptions::default()
        },
    )
    .unwrap();
    assert_eq!(fresh.guid, LEASE_GUID);
    assert_eq!(fresh.renew_count, 1);
    assert_eq!(fresh.started_at, 2000.0);
    assert_eq!(fresh.expires_at, 2300.0);
    assert_eq!(fresh.sub_key_bag_bytes, 64);
}

#[test]
fn lease_requests_surface_rejections_and_bad_identity() {
    let profile_data = lease_profile_data();
    let identity = SbsyncIdentity {
        profile_guid: LEASE_GUID,
        profile_data: &profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    let rejected = dict(vec![
        ("failureType", Value::String("5113".into())),
        (
            "customerMessage",
            Value::String("Subscription required".into()),
        ),
    ]);
    let error = lease_start(
        &MockPost::new(200, plist_bytes(&rejected)),
        &identity,
        &LeaseRequestOptions::default(),
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("subPlaybackDispatch lease-start rejected"), "{message}");
    assert!(message.contains("[5113]"), "{message}");

    let http_error = lease_start(
        &MockPost::new(401, b"denied".to_vec()),
        &identity,
        &LeaseRequestOptions::default(),
    )
    .unwrap_err();
    assert!(http_error.to_string().contains("401"));

    let bad_guid_identity = SbsyncIdentity {
        profile_guid: "not-a-valid-guid",
        profile_data: &profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    assert!(lease_start(
        &MockPost::new(200, lease_reply(900, false)),
        &bad_guid_identity,
        &LeaseRequestOptions::default(),
    )
    .is_err());

    let short_profile = [0u8; 59];
    let bad_profile_identity = SbsyncIdentity {
        profile_guid: LEASE_GUID,
        profile_data: &short_profile,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    assert!(lease_start(
        &MockPost::new(200, lease_reply(900, false)),
        &bad_profile_identity,
        &LeaseRequestOptions::default(),
    )
    .is_err());

    let client = MockPost::new(200, lease_reply(900, false));
    lease_start(
        &client,
        &identity,
        &LeaseRequestOptions {
            guid: Some("override-guid"),
            ..LeaseRequestOptions::default()
        },
    )
    .unwrap();
    let body = request_json(&client.calls.lock().unwrap()[0]);
    assert_eq!(body["guid"], "override-guid");
}

// ---- dispatch_document_with_sbsync ----

fn dispatch_reply_with_playlist() -> Vec<u8> {
    plist_bytes(&dict(vec![
        ("status", Value::Integer(0.into())),
        (
            "songList",
            Value::Array(vec![dict(vec![(
                "playlistUrl",
                Value::String("https://play.itunes.apple.com/master.m3u8".into()),
            )])]),
        ),
    ]))
}

fn sbsync_identity<'a>(profile_data: &'a [u8]) -> SbsyncIdentity<'a> {
    SbsyncIdentity {
        profile_guid: LEASE_GUID,
        profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    }
}

#[test]
fn dispatch_document_with_sbsync_returns_doc_and_packet() {
    let profile_data = lease_profile_data();
    let identity = sbsync_identity(&profile_data);
    let client = MockPost::new(200, dispatch_reply_with_playlist());

    let (document, packet) = dispatch_document_with_sbsync(
        &client,
        &identity,
        "6806126921",
        &[],
        SYNC_TYPE_TRACK,
        None,
        false,
    )
    .unwrap();

    assert!(document.as_dictionary().is_some());
    assert_eq!(packet.len(), 708, "non-bootstrap sbsync packet is 708 bytes");

    // The request body carries the base64 sbsync + the profile guid.
    let calls = client.calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let body = parse_plist(&calls[0].2);
    let map = body.as_dictionary().expect("dispatch body is a plist dictionary");
    let encoded = map.get("sbsync").and_then(Value::as_string).expect("sbsync field");
    assert_eq!(BASE64_STANDARD.decode(encoded).unwrap(), packet);
    let guid = map.get("guid").and_then(Value::as_string).expect("guid field");
    assert_eq!(guid, LEASE_GUID);

    // The packet decrypts to the expected identity (sync type, dsid, mid60).
    let machine_id18 = machine_id18_from_guid(LEASE_GUID).unwrap();
    let decrypted = decrypt_sbsync(&packet, LEASE_DSID, &machine_id18).unwrap();
    assert!(decrypted.mac_ok && decrypted.header_ok);
    assert_eq!(decrypted.tlvs[0].val, (SYNC_TYPE_TRACK as u32).to_be_bytes());
    assert_eq!(decrypted.tlvs[1].val, LEASE_DSID.to_be_bytes());
    assert_eq!(decrypted.tlvs[6].val, profile_data);
}

#[test]
fn dispatch_document_with_sbsync_bootstrap_packet_is_628() {
    let profile_data = lease_profile_data();
    let identity = sbsync_identity(&profile_data);
    let client = MockPost::new(200, dispatch_reply_with_playlist());

    let (_, packet) = dispatch_document_with_sbsync(
        &client,
        &identity,
        "6806126921",
        &[],
        SYNC_TYPE_TRACK,
        None,
        true,
    )
    .unwrap();
    assert_eq!(packet.len(), 628, "bootstrap sbsync packet is 628 bytes");
}

#[test]
fn dispatch_document_with_sbsync_explicit_guid_wins() {
    let profile_data = lease_profile_data();
    let identity = sbsync_identity(&profile_data);
    let client = MockPost::new(200, dispatch_reply_with_playlist());

    dispatch_document_with_sbsync(
        &client,
        &identity,
        "6806126921",
        &[],
        SYNC_TYPE_TRACK,
        Some("explicit-guid"),
        false,
    )
    .unwrap();
    let calls = client.calls.lock().unwrap();
    let body = parse_plist(&calls[0].2);
    let guid = body
        .as_dictionary()
        .unwrap()
        .get("guid")
        .and_then(Value::as_string)
        .unwrap();
    assert_eq!(guid, "explicit-guid");
}

#[test]
fn dispatch_document_with_sbsync_empty_profile_guid_errors() {
    // machine_id18_from_guid rejects an empty guid, so dispatch fails before
    // the request is made (mirrors hiro, where build_sbsync errors first).
    let profile_data = lease_profile_data();
    let identity = SbsyncIdentity {
        profile_guid: "",
        profile_data: &profile_data,
        session_dsid: LEASE_DSID,
        session_guid: "session-guid",
    };
    let client = MockPost::new(200, dispatch_reply_with_playlist());
    let result = dispatch_document_with_sbsync(
        &client,
        &identity,
        "6806126921",
        &[],
        SYNC_TYPE_TRACK,
        None,
        false,
    );
    assert!(result.is_err());
    assert!(client.calls.lock().unwrap().is_empty(), "no request should be sent");
}
