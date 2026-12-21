//! Unit tests for `Runtime::provision_device` (hiro `Runtime.provision_device`
//! and `backends/port.py` `PortBackend.provision`): identity/F2 reuse,
//! storefront selection, persistence, and the provisioning request chain.

use super::*;

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use reprise_auth::identity::{android_id_from_username, build_identity, identity_from_username};
use reprise_auth::profile::STORE_BAG_URL;
use reprise_net::http::{HttpError, HttpGet, HttpPost, HttpResponse, HttpStream};
use serde_json::json;

const START_URL: &str = "https://auth.example/start";
const FINISH_URL: &str = "https://auth.example/finish";

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../reprise-auth/tests/fixtures/provisioning_vectors.json"
    ))
    .unwrap()
}

fn unhex(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert!(bytes.len() % 2 == 0);
    bytes
        .chunks(2)
        .map(|pair| {
            let hi = (pair[0] as char).to_digit(16).unwrap();
            let lo = (pair[1] as char).to_digit(16).unwrap();
            (hi * 16 + lo) as u8
        })
        .collect()
}

/// Deterministic provisioning material matching the recorded fixture responses.
fn fixture_material() -> ([u8; 20], BodyEntropy) {
    let fixture = fixture();
    let session = &fixture["session"];
    let hardware: [u8; 20] = unhex(session["hardware_hash"].as_str().unwrap())
        .try_into()
        .unwrap();
    let raw = unhex(session["entropy"].as_str().unwrap());
    assert_eq!(raw.len(), 84);
    let entropy = BodyEntropy {
        session_random: raw[..32].to_vec(),
        first_nonce: raw[32..52].to_vec(),
        second_nonce: raw[52..72].to_vec(),
        padding: raw[72..84].to_vec(),
    };
    (hardware, entropy)
}

fn json_response(value: Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: serde_json::to_vec(&value).unwrap(),
        headers: Vec::new(),
    }
}

fn xml_response(value: plist::Value) -> HttpResponse {
    let mut body = Vec::new();
    plist::to_writer_xml(&mut body, &value).unwrap();
    HttpResponse {
        status: 200,
        body,
        headers: Vec::new(),
    }
}

fn plist_dict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    let mut dict = plist::Dictionary::new();
    for (key, value) in pairs {
        dict.insert(key.to_owned(), value);
    }
    plist::Value::Dictionary(dict)
}

struct ProvisionMock {
    spim: Vec<u8>,
    ptm: Vec<u8>,
    trust_key: Vec<u8>,
    seen: Mutex<Vec<(&'static str, String)>>,
}

impl ProvisionMock {
    fn new() -> Arc<Self> {
        let fixture = fixture();
        let session = &fixture["session"];
        Arc::new(Self {
            spim: unhex(session["challenge"].as_str().unwrap()),
            ptm: unhex(session["store"]["ptm"].as_str().unwrap()),
            trust_key: unhex(session["trust_key"].as_str().unwrap()),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn take_seen(&self) -> Vec<(&'static str, String)> {
        self.seen.lock().unwrap().clone()
    }
}

impl HttpGet for ProvisionMock {
    fn get(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        self.seen.lock().unwrap().push(("GET", url.to_owned()));
        match url {
            STORE_BAG_URL => Ok(json_response(json!({
                "amd-finish-provisioning": FINISH_URL
            }))),
            other => panic!("unexpected GET {other}"),
        }
    }
}

impl HttpPost for ProvisionMock {
    fn post(
        &self,
        url: &str,
        _headers: &BTreeMap<String, String>,
        _body: &[u8],
    ) -> std::result::Result<HttpResponse, HttpError> {
        self.seen.lock().unwrap().push(("POST", url.to_owned()));
        match url {
            START_URL => Ok(json_response(json!({
                "Response": {
                    "Status": {"ec": 0},
                    "spim": base64::engine::general_purpose::STANDARD.encode(&self.spim)
                }
            }))),
            FINISH_URL => Ok(xml_response(plist_dict(vec![
                (
                    "transportKey",
                    plist::Value::String(
                        base64::engine::general_purpose::STANDARD.encode(&self.trust_key),
                    ),
                ),
                (
                    "settingInfo",
                    plist::Value::String(
                        base64::engine::general_purpose::STANDARD.encode(&self.ptm),
                    ),
                ),
            ]))),
            other => panic!("unexpected POST {other}"),
        }
    }
}

impl HttpStream for ProvisionMock {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        _writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError> {
        Err(HttpError::new("mock does not support streaming"))
    }
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn temp_state(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "reprise_provision_device_{}_{}_{}",
        std::process::id(),
        n,
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn mock_runtime(state: &Path, mock: Arc<ProvisionMock>) -> Runtime {
    Runtime::create_with(
        &state.to_string_lossy(),
        &CreateOptions {
            http: Some(mock),
            backend: "port",
            ..Default::default()
        },
    )
    .unwrap()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn provision_fixture(
    runtime: &Runtime,
    username: &str,
    storefront: Option<&str>,
) -> Result<DeviceProfile> {
    let (hardware, entropy) = fixture_material();
    runtime.provision_device_with_material(
        username,
        Some(START_URL),
        storefront,
        Some(hardware),
        Some(entropy),
    )
}

#[test]
fn provision_device_writes_identity_and_device() {
    let state = temp_state("explicit");
    let mock = ProvisionMock::new();
    let runtime = mock_runtime(&state, mock.clone());

    let profile = provision_fixture(&runtime, "user@example.com", Some("143465-2,29")).unwrap();

    let expected = identity_from_username("user@example.com", None).unwrap();
    assert_eq!(profile.platform_name, "store");
    assert_eq!(profile.android_id, expected.android_id);
    assert_eq!(profile.guid, expected.guid);
    assert_eq!(profile.storefront, "143465-2,29");

    let identity = read_json(&state.join("identity.json"));
    assert_eq!(
        identity,
        json!({
            "username": "user@example.com",
            "android_id": expected.android_id,
            "guid": expected.guid,
            "device_id": expected.device_id,
        })
    );
    let device = read_json(&state.join("device.json"));
    assert_eq!(device["android_id"], expected.android_id);
    assert_eq!(device["guid"], expected.guid);
    assert_eq!(device["storefront"], "143465-2,29");
    assert_eq!(device["platform_name"], "store");
    assert_eq!(
        mock.take_seen(),
        vec![
            ("GET", STORE_BAG_URL.to_owned()),
            ("POST", START_URL.to_owned()),
            ("POST", FINISH_URL.to_owned()),
        ]
    );
}

#[test]
fn provision_device_storefront_falls_back_to_session_then_default() {
    let with_session = temp_state("session");
    fs::write(
        with_session.join("store.json"),
        serde_json::to_vec(&json!({
            "guid": "account-guid",
            "storefront": "143450-7,35",
        }))
        .unwrap(),
    )
    .unwrap();
    let profile = provision_fixture(
        &mock_runtime(&with_session, ProvisionMock::new()),
        "session@example.com",
        None,
    )
    .unwrap();
    assert_eq!(profile.storefront, "143450-7,35");

    let without_session = temp_state("default");
    let profile = provision_fixture(
        &mock_runtime(&without_session, ProvisionMock::new()),
        "default@example.com",
        None,
    )
    .unwrap();
    assert_eq!(profile.storefront, "143441-1,29");
}

#[test]
fn provision_device_preserves_wrapper_f2_from_existing_device() {
    let state = temp_state("f2");
    let username = "legacy@example.com";
    let android_id = android_id_from_username(username).unwrap();
    let custom_f2 = "abcdef12345678";
    let legacy = build_identity(&android_id, custom_f2, "").unwrap();
    fs::write(
        state.join("device.json"),
        serde_json::to_vec(&json!({
            "android_id": android_id,
            "guid": legacy.guid,
        }))
        .unwrap(),
    )
    .unwrap();

    let profile = provision_fixture(
        &mock_runtime(&state, ProvisionMock::new()),
        username,
        Some("143465-2,29"),
    )
    .unwrap();

    assert_eq!(profile.guid.split('.').nth(1), Some(custom_f2));
    assert_eq!(profile.guid, legacy.guid);
    assert_eq!(
        read_json(&state.join("identity.json"))["username"],
        username
    );
}

#[test]
fn provision_device_requires_username_when_identity_absent() {
    let state = temp_state("nouser");
    let mock = ProvisionMock::new();
    let runtime = mock_runtime(&state, mock.clone());
    let error = runtime
        .provision_device("", Some(START_URL), Some("143465-2,29"))
        .unwrap_err();
    assert!(
        error.to_string().contains("needs a username"),
        "unexpected error: {error}"
    );
    assert!(mock.take_seen().is_empty());
    assert!(!state.join("identity.json").exists());
    assert!(!state.join("device.json").exists());
}
