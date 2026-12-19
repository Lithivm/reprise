use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reprise_auth::adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use reprise_auth::identity::{build_identity, f2_from_android_id};
use reprise_auth::profile::{storefront_region, DeviceProfile};
use reprise_auth::store::{
    decode_store_body, storefront_from_bag, validate_store_profile, Cookie, CookieJar, StoreClient,
    StoreSession, StoreSigner, AMD_ACTION_HEADER, AMD_DATA_HEADER, DEFAULT_AGENT,
};
use reprise_net::{HttpGet, HttpError, HttpPost, HttpResponse};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
struct Recorded {
    method: &'static str,
    url: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

type Handler = Box<dyn Fn(&Recorded) -> HttpResponse + Send + Sync>;

struct MockHttp {
    handler: Handler,
    seen: Mutex<Vec<Recorded>>,
}

impl MockHttp {
    fn new<F>(handler: F) -> Self
    where
        F: Fn(&Recorded) -> HttpResponse + Send + Sync + 'static,
    {
        Self {
            handler: Box::new(handler),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, item: Recorded) -> HttpResponse {
        let response = (self.handler)(&item);
        self.seen.lock().unwrap().push(item);
        response
    }

    fn seen(&self) -> Vec<Recorded> {
        self.seen.lock().unwrap().clone()
    }
}

impl HttpGet for MockHttp {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        _range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        Ok(self.record(Recorded {
            method: "GET",
            url: url.to_owned(),
            headers: headers.clone(),
            body: Vec::new(),
        }))
    }
}

impl HttpPost for MockHttp {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        Ok(self.record(Recorded {
            method: "POST",
            url: url.to_owned(),
            headers: headers.clone(),
            body: body.to_owned(),
        }))
    }
}

fn plain_response(status: u16, body: Vec<u8>) -> HttpResponse {
    HttpResponse {
        status,
        body,
        headers: Vec::new(),
    }
}

fn json_response(value: Value) -> HttpResponse {
    plain_response(200, serde_json::to_vec(&value).unwrap())
}

fn plist_xml(value: plist::Value) -> Vec<u8> {
    let mut out = Vec::new();
    plist::to_writer_xml(&mut out, &value).unwrap();
    out
}

fn plist_dict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    let mut dict = plist::Dictionary::new();
    for (key, value) in pairs {
        dict.insert(key.to_owned(), value);
    }
    plist::Value::Dictionary(dict)
}

fn plist_response(value: plist::Value, headers: Vec<(&str, &str)>) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: plist_xml(value),
        headers: headers
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
    }
}

fn parse_plist_body(body: &[u8]) -> plist::Value {
    plist::Value::from_reader(std::io::Cursor::new(body)).unwrap()
}

fn plist_string<'a>(value: &'a plist::Value, key: &str) -> Option<&'a str> {
    value.as_dictionary()?.get(key)?.as_string()
}

#[derive(Default)]
struct FakeSap {
    bodies: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl StoreSigner for FakeSap {
    fn sign(&self, body: &[u8]) -> reprise_auth::Result<Vec<u8>> {
        self.bodies.lock().unwrap().push(body.to_vec());
        Ok(format!("sig-{}", body.len()).into_bytes())
    }
}

struct FakeStore {
    require_code: bool,
    codes: Mutex<Vec<String>>,
}

impl FakeStore {
    fn new(require_code: bool) -> Self {
        Self {
            require_code,
            codes: Mutex::new(Vec::new()),
        }
    }

    fn handle(&self, call: &Recorded) -> HttpResponse {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/WebObjects/MZFinance.woa/wa/authenticate",
                "storeFrontId": "143462-1,31",
                "storefront-header-suffix": " t:amp31",
                "account-flags": "https://buy.example/commerce/account/flags",
            }));
        }
        if call.url.ends_with("/authenticate") {
            let payload = parse_plist_body(&call.body);
            if !call.headers.contains_key("X-Apple-ActionSignature") {
                return plain_response(400, Vec::new());
            }
            let password = plist_string(&payload, "password").unwrap_or("").to_owned();
            if self.require_code && password.len() == "hunter2".len() {
                return json_response(json!({"errorCode": -22947}));
            }
            if self.require_code {
                self.codes
                    .lock()
                    .unwrap()
                    .push(password[password.len() - 6..].to_owned());
            }
            let result = plist_dict(vec![
                ("status", plist::Value::Integer(0i64.into())),
                ("m-allowed", plist::Value::Boolean(true)),
                (
                    "action",
                    plist_dict(vec![("kind", plist::Value::String("SetUserAndReset".to_owned()))]),
                ),
                (
                    "dsPersonId",
                    plist::Value::String("1234567".to_owned()),
                ),
                (
                    "passwordToken",
                    plist::Value::String("token-abc".to_owned()),
                ),
                ("customerMessage", plist::Value::String(String::new())),
            ]);
            return plist_response(
                result,
                vec![
                    ("Set-Cookie", "mz_s=abc; Path=/; Max-Age=3600"),
                    ("Set-Cookie", "mz_t=def; Path=/"),
                    ("x-set-apple-store-front", "143462-1,31"),
                ],
            );
        }
        if call.url.ends_with("/account/flags") {
            return json_response(json!({"ok": true}));
        }
        plain_response(404, Vec::new())
    }
}

fn store_client<H: HttpGet + HttpPost>(http: H, sap: Arc<FakeSap>) -> StoreClient<H> {
    StoreClient::new(http)
        .with_guid("guid-111")
        .with_machine_id_header("machine")
        .with_otp_header(|| "otp".to_owned())
        .with_signer(Box::new(FakeSapProxy(sap)))
        .with_clock(|| 1700000000.0)
}

struct FakeSapProxy(Arc<FakeSap>);

impl StoreSigner for FakeSapProxy {
    fn sign(&self, body: &[u8]) -> reprise_auth::Result<Vec<u8>> {
        self.0.sign(body)
    }
}

fn test_store_http(store: Arc<FakeStore>) -> MockHttp {
    MockHttp::new(move |call| store.handle(call))
}

fn store_profile(android_id: &str, guid: &str) -> DeviceProfile {
    DeviceProfile::new(
        android_id,
        guid,
        StateBody {
            profile: PROFILE_STORE,
            profile_data: vec![0u8; 60],
            secondary: vec![0u8; 272],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    )
}

#[test]
fn cookie_domain_path_and_expiry_matching() {
    let mut jar = CookieJar::new();
    jar.update_from_headers("https://buy.example/a", vec![("Set-Cookie", "a=1; Path=/")]);
    assert!(jar.header_for("https://buy.example/x", None).contains("a=1"));
    assert!(!jar.header_for("https://other.example/", None).contains("a=1"));
}

#[test]
fn cookie_expiry_drops_cookie() {
    let mut jar = CookieJar::new();
    jar.cookies.push(Cookie {
        name: "a".to_owned(),
        value: "1".to_owned(),
        domain: "buy.example".to_owned(),
        path: "/".to_owned(),
        expires: Some(1000.0),
    });
    assert_eq!(jar.header_for("https://buy.example/", Some(2000.0)), "");
    assert!(jar.header_for("https://buy.example/", Some(500.0)).contains("a=1"));
}

#[test]
fn cookie_jar_round_trip_and_cookie_attributes() {
    let mut jar = CookieJar::new();
    jar.update_from_headers(
        "https://buy.example/a",
        vec![(
            "Set-Cookie",
            "a=1; Domain=.buy.example; Path=/sub; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
        )],
    );
    assert!(jar.header_for("https://buy.example/sub/x", Some(0.0)).contains("a=1"));
    assert!(!jar.header_for("https://buy.example/other", Some(0.0)).contains("a=1"));
    let restored = CookieJar::from_list(&jar.to_list());
    assert_eq!(
        restored.header_for("https://buy.example/sub/x", Some(0.0)),
        jar.header_for("https://buy.example/sub/x", Some(0.0))
    );
    assert_eq!(jar.cookies[0].path, "/sub");
}

#[test]
fn decode_store_body_supports_json_and_plist() {
    assert_eq!(decode_store_body(br#"{"a":1}"#).unwrap(), json!({"a": 1}));
    let xml = plist_xml(plist_dict(vec![("a", plist::Value::Integer(1i64.into()))]));
    assert_eq!(decode_store_body(&xml).unwrap(), json!({"a": 1}));
    assert!(decode_store_body(b"plain text").unwrap_err().to_string().contains("unrecognised"));
    assert!(decode_store_body(b"  ").unwrap_err().to_string().contains("empty"));
}

#[test]
fn storefront_composition() {
    assert_eq!(
        storefront_from_bag(&json!({"storeFrontId": "1", "storefront-header-suffix": " s"})),
        "1 s"
    );
    assert_eq!(storefront_from_bag(&json!({})), "143441");
}

#[test]
fn successful_login_records_headers_cookies_and_payload() {
    let store = Arc::new(FakeStore::new(false));
    let http = test_store_http(store.clone());
    let sap = Arc::new(FakeSap::default());
    let mut client = store_client(http, sap.clone());
    let session = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap();
    assert_eq!(session.dsid(), "1234567");
    assert!(!sap.bodies.lock().unwrap().is_empty());
    assert_eq!(session.storefront, "143462-1,31");
    assert!(session
        .cookies
        .lock()
        .unwrap()
        .header_for("https://buy.example/", None)
        .contains("mz_s=abc"));
    let seen = client.http.seen();
    let call = &seen[1];
    let payload = parse_plist_body(&call.body);
    assert_eq!(plist_string(&payload, "guid"), Some("guid-111"));
    assert_eq!(plist_string(&payload, "why"), Some("signIn"));
    assert_eq!(plist_string(&payload, "rmp"), Some("0"));
    assert!(call.headers.contains_key("X-Apple-AMD"));
    assert!(call.headers.contains_key("X-Apple-Store-Front"));
    assert_eq!(call.headers["User-Agent"], DEFAULT_AGENT);
}

#[test]
fn verification_code_retry() {
    let store = Arc::new(FakeStore::new(true));
    let http = test_store_http(store.clone());
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let mut callback = || "123456".to_owned();
    let session = client
        .login(
            "user@example.com",
            "hunter2",
            Some(&mut callback),
            None,
            None,
        )
        .unwrap();
    assert_eq!(*store.codes.lock().unwrap(), vec!["123456".to_owned()]);
    assert_eq!(session.dsid(), "1234567");
}

#[test]
fn missing_two_factor_callback_fails() {
    let store = Arc::new(FakeStore::new(true));
    let http = test_store_http(store);
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let error = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap_err();
    assert!(error.to_string().contains("-22947"));
}

#[test]
fn rejected_login_raises_with_error_hints() {
    let rejecting = Arc::new(Mutex::new(0usize));
    let counter = rejecting.clone();
    let http = MockHttp::new(move |call| {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
            }));
        }
        *counter.lock().unwrap() += 1;
        let result = plist_dict(vec![(
            "failureType",
            plist::Value::String("-5001".to_owned()),
        )]);
        plist_response(result, vec![])
    });
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let error = client
        .login("user@example.com", "wrong", None, None, None)
        .unwrap_err();
    assert!(error.to_string().contains("failure -5001"));

    for (code, expected) in [("-29004", "Invalid device state"), ("3058", "device slot limit")] {
        let http = MockHttp::new(move |call| {
            if call.url.contains("bag.xml") {
                return json_response(json!({
                    "authenticateAccount": "https://buy.example/authenticate",
                }));
            }
            json_response(json!({"failureType": code, "errorCode": code}))
        });
        let mut client = store_client(http, Arc::new(FakeSap::default()));
        let error = client
            .login("user@example.com", "hunter2", None, None, None)
            .unwrap_err();
        let message = error.to_string();
        assert!(message.contains(code), "{message}");
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn signed_request_carries_credentials_and_updates_cookies() {
    let store = Arc::new(FakeStore::new(false));
    let http = test_store_http(store);
    let sap = Arc::new(FakeSap::default());
    let mut client = store_client(http, sap.clone());
    let mut session = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap();
    let signed_before = sap.bodies.lock().unwrap().len();
    let response = client
        .request(&mut session, "account-flags", b"", "GET", None, None, true)
        .unwrap();
    assert_eq!(response.status, 200);
    let seen = client.http.seen();
    let call = seen.last().unwrap();
    assert_eq!(call.method, "GET");
    assert_eq!(call.url, "https://buy.example/commerce/account/flags");
    assert_eq!(call.headers["X-Dsid"], "1234567");
    assert_eq!(call.headers["X-Token"], "token-abc");
    assert!(call.headers.contains_key("X-Apple-ActionSignature"));
    assert!(call.headers["Cookie"].contains("mz_s=abc"));
    assert!(!call.headers.contains_key("Content-Type"));
    assert_eq!(sap.bodies.lock().unwrap().len(), signed_before + 1);
}

#[test]
fn session_round_trip_and_legacy_agent_normalization() {
    let store = Arc::new(FakeStore::new(false));
    let http = test_store_http(store);
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let session = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap();
    let restored = StoreSession::from_dict(&session.to_dict()).unwrap();
    assert_eq!(restored.dsid(), session.dsid());
    assert_eq!(restored.password_token(), session.password_token());

    let legacy = StoreSession::from_dict(&json!({
        "guid": "GUID123",
        "user_agent": "Music/6.0 Android/13 model/Pixel 7 build/TQ3A.230805.001 (dt:65) ",
        "machine_id": "MID",
        "storefront": "143480-2,31",
        "cookies": [],
        "account": {"dsPersonId": "1", "passwordToken": "tok"},
    }))
    .unwrap();
    assert_eq!(
        legacy.user_agent,
        "Music/6.0 Android/13 model/Pixel 7 build/TQ3A.230805.001 (dt:66)"
    );
}

#[test]
fn login_android_uses_full_profile_guid_and_override() {
    let android_id = "4b83c5e60a33f2d6";
    let f2 = f2_from_android_id(android_id).unwrap();
    let identity = build_identity(android_id, &f2, "").unwrap();
    assert_eq!(identity.guid.len(), 111);
    let profile = store_profile(android_id, &identity.guid);
    let expected_store_id = profile.store_id().unwrap();

    let store = Arc::new(FakeStore::new(false));
    let http = test_store_http(store.clone());
    let mut client = StoreClient::from_profile(
        http,
        profile.clone(),
        Some(Box::new(FakeSap::default())),
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap();
    assert_eq!(client.guid, expected_store_id);
    assert_eq!(client.guid.len(), 12);
    let session = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap();
    let seen = client.http.seen();
    let payload = parse_plist_body(&seen[1].body);
    assert_eq!(plist_string(&payload, "guid"), Some(identity.guid.as_str()));
    assert_eq!(session.guid, identity.guid);

    let store2 = Arc::new(FakeStore::new(false));
    let http2 = test_store_http(store2);
    let mut client2 = StoreClient::from_profile(
        http2,
        profile.clone(),
        Some(Box::new(FakeSap::default())),
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap();
    let session2 = client2
        .login(
            "user@example.com",
            "hunter2",
            None,
            Some("custom-guid-override"),
            None,
        )
        .unwrap();
    let seen2 = client2.http.seen();
    let payload2 = parse_plist_body(&seen2[1].body);
    assert_eq!(plist_string(&payload2, "guid"), Some("custom-guid-override"));
    assert_eq!(session2.guid, "custom-guid-override");

    let store3 = Arc::new(FakeStore::new(false));
    let http3 = test_store_http(store3);
    let mut client3 = StoreClient::from_profile(
        http3,
        profile,
        Some(Box::new(FakeSap::default())),
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap();
    let session3 = client3
        .login("user@example.com", "hunter2", None, None, Some("macos"))
        .unwrap();
    let seen3 = client3.http.seen();
    let payload3 = parse_plist_body(&seen3[1].body);
    assert_eq!(
        plist_string(&payload3, "guid"),
        Some(expected_store_id.as_str())
    );
    assert_eq!(session3.guid, expected_store_id);
}

struct Native2FAStore {
    codes: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl Native2FAStore {
    fn handle(&self, call: &Recorded) -> HttpResponse {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
            }));
        }
        let payload = parse_plist_body(&call.body);
        let attempt = plist_string(&payload, "attempt").unwrap_or("");
        if attempt == "1" {
            return json_response(json!({
                "pings": [],
                "failureType": "-5000",
                "errorCode": "-22947",
                "customerMessage": "Check the account information you entered and try again.",
                "m-allowed": false,
                "cancel-purchase-batch": true,
            }));
        }
        let password = plist_string(&payload, "password").unwrap_or("").to_owned();
        self.codes
            .lock()
            .unwrap()
            .push(password[password.len() - 6..].to_owned());
        json_response(json!({
            "status": -128,
            "m-allowed": true,
            "action": {"kind": "SetUserAndReset"},
            "dsPersonId": "987654321",
            "passwordToken": "native-2fa-pt",
            "x-set-apple-store-front": "143462-1,31",
        }))
    }
}

#[test]
fn native_2fa_challenge_sequences_attempts_and_otp() {
    let android_id = "4b83c5e60a33f2d6";
    let f2 = f2_from_android_id(android_id).unwrap();
    let long_guid = build_identity(android_id, &f2, "").unwrap().guid;
    let state = Arc::new(Native2FAStore {
        codes: Mutex::new(Vec::new()),
        calls: AtomicUsize::new(0),
    });
    let http = MockHttp::new({
        let state = state.clone();
        move |call| state.handle(call)
    });
    let ticks = Arc::new(AtomicUsize::new(0));
    let tick_counter = ticks.clone();
    let sap = Arc::new(FakeSap::default());
    let mut client = StoreClient::new(http)
        .with_guid("SHORT12GUID0")
        .with_machine_id_header("machine-80b")
        .with_otp_header(move || {
            let tick = tick_counter.fetch_add(1, Ordering::SeqCst) + 1;
            format!("otp-{tick}")
        })
        .with_signer(Box::new(FakeSapProxy(sap.clone())))
        .with_clock(|| 1700000000.0);
    let prompted = Cell::new(0);
    let mut callback = || {
        prompted.set(prompted.get() + 1);
        " 654 321 ".to_owned()
    };
    let session = client
        .login(
            "user@example.com",
            "hunter2",
            Some(&mut callback),
            Some(&long_guid),
            Some("android"),
        )
        .unwrap();
    assert_eq!(prompted.get(), 1);
    assert_eq!(*state.codes.lock().unwrap(), vec!["654321".to_owned()]);
    let seen = client.http.seen();
    assert_eq!(seen.len(), 3);
    let p1 = parse_plist_body(&seen[1].body);
    let p2 = parse_plist_body(&seen[2].body);
    assert_eq!(plist_string(&p1, "attempt"), Some("1"));
    assert_eq!(plist_string(&p1, "password"), Some("hunter2"));
    assert_eq!(plist_string(&p1, "guid"), Some(long_guid.as_str()));
    assert_eq!(plist_string(&p2, "attempt"), Some("2"));
    assert_eq!(plist_string(&p2, "password"), Some("hunter2654321"));
    assert_eq!(plist_string(&p2, "guid"), Some(long_guid.as_str()));
    assert_eq!(plist_string(&p2, "why"), Some("signIn"));
    assert_eq!(plist_string(&p2, "createSession"), Some("true"));
    assert_eq!(plist_string(&p2, "rmp"), Some("0"));
    assert!(!p2.as_dictionary().unwrap().contains_key("credentialSource"));
    assert!(!seen[2].headers.contains_key("X-DSID"));
    assert_ne!(seen[1].headers["X-Apple-AMD"], seen[2].headers["X-Apple-AMD"]);
    assert_eq!(sap.bodies.lock().unwrap().len(), 2);
    assert_eq!(session.guid, long_guid);
    assert_eq!(session.dsid(), "987654321");
    assert_eq!(session.password_token(), "native-2fa-pt");
    assert_eq!(session.storefront, "143462-1,31");
}

fn always_code_http() -> MockHttp {
    MockHttp::new(|call| {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
            }));
        }
        plist_response(
            plist_dict(vec![
                ("failureType", plist::Value::String("-5000".to_owned())),
                ("errorCode", plist::Value::String("-22947".to_owned())),
                ("m-allowed", plist::Value::Boolean(false)),
            ]),
            vec![],
        )
    })
}

#[test]
fn native_2fa_errors_include_guidance_and_do_not_loop() {
    let mut client = store_client(always_code_http(), Arc::new(FakeSap::default()));
    let error = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("-22947"), "{error}");
    assert!(error.contains("--two-factor"), "{error}");

    let mut client = store_client(always_code_http(), Arc::new(FakeSap::default()));
    let mut callback = || "111222".to_owned();
    let error = client
        .login(
            "user@example.com",
            "hunter2",
            Some(&mut callback),
            None,
            None,
        )
        .unwrap_err()
        .to_string();
    assert_eq!(client.http.seen().len(), 3);
    assert!(error.contains("attempt=2"), "{error}");
    assert!(error.contains("-22947"), "{error}");
}

#[test]
fn login_retries_on_cross_storefront_set_user_and_reset() {
    let native_calls = Arc::new(AtomicUsize::new(0));
    let calls = native_calls.clone();
    let http = MockHttp::new(move |call| {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
                "storefront-header-suffix": " t:amp31",
            }));
        }
        let index = calls.fetch_add(1, Ordering::SeqCst) + 1;
        if index == 1 {
            return HttpResponse {
                status: 200,
                body: plist_xml(plist_dict(vec![
                    (
                        "action",
                        plist_dict(vec![(
                            "kind",
                            plist::Value::String("SetUserAndReset".to_owned()),
                        )]),
                    ),
                    ("m-allowed", plist::Value::Boolean(false)),
                ])),
                headers: vec![
                    ("x-set-apple-store-front".to_owned(), "143480-2,31".to_owned()),
                    ("set-cookie".to_owned(), "itspod=6; Path=/".to_owned()),
                ],
            };
        }
        plist_response(
            plist_dict(vec![
                (
                    "action",
                    plist_dict(vec![(
                        "kind",
                        plist::Value::String("SetUserAndReset".to_owned()),
                    )]),
                ),
                ("m-allowed", plist::Value::Boolean(true)),
                (
                    "dsPersonId",
                    plist::Value::String("17741610157".to_owned()),
                ),
                (
                    "passwordToken",
                    plist::Value::String("tr-token".to_owned()),
                ),
            ]),
            vec![("x-set-apple-store-front", "143480-2,31")],
        )
    });
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let session = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap();
    assert_eq!(native_calls.load(Ordering::SeqCst), 2);
    let seen = client.http.seen();
    assert_eq!(seen[1].headers["X-Apple-Store-Front"], "143462-1,31 t:amp31");
    assert_eq!(seen[2].headers["X-Apple-Store-Front"], "143480-2,31");
    assert_eq!(seen[2].headers["Accept-Language"], "tr-TR");
    assert!(seen[2].headers["Cookie"].contains("itspod=6"));
    assert_eq!(session.storefront, "143480-2,31");
    assert_eq!(session.password_token(), "tr-token");
    assert_eq!(storefront_region(Some("143480-2,31"), "en_US").0, "tr_TR");
}

#[test]
fn set_user_and_reset_rejection_surfaces_missing_fields() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let http = MockHttp::new(move |call| {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
                "storefront-header-suffix": " t:amp31",
            }));
        }
        counter.fetch_add(1, Ordering::SeqCst);
        plist_response(
            plist_dict(vec![
                (
                    "action",
                    plist_dict(vec![(
                        "kind",
                        plist::Value::String("SetUserAndReset".to_owned()),
                    )]),
                ),
                ("m-allowed", plist::Value::Boolean(false)),
            ]),
            vec![("x-set-apple-store-front", "143480-2,31")],
        )
    });
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let error = client
        .login("user@example.com", "hunter2", None, None, None)
        .unwrap_err()
        .to_string();
    assert_eq!(client.http.seen().len(), 3);
    assert!(error.contains("action SetUserAndReset"), "{error}");
    assert!(error.contains("m-allowed false"), "{error}");
}

#[test]
fn post_2fa_cross_storefront_reset_clears_consumed_code() {
    let native_calls = Arc::new(AtomicUsize::new(0));
    let calls = native_calls.clone();
    let http = MockHttp::new(move |call| {
        if call.url.contains("bag.xml") {
            return json_response(json!({
                "authenticateAccount": "https://buy.example/authenticate",
                "storeFrontId": "143462-1,31",
                "storefront-header-suffix": " t:amp31",
            }));
        }
        let index = calls.fetch_add(1, Ordering::SeqCst) + 1;
        if index == 1 {
            return json_response(json!({
                "failureType": "-5000",
                "errorCode": "-22947",
                "m-allowed": false,
            }));
        }
        if index == 2 {
            return HttpResponse {
                status: 200,
                body: plist_xml(plist_dict(vec![
                    (
                        "action",
                        plist_dict(vec![(
                            "kind",
                            plist::Value::String("SetUserAndReset".to_owned()),
                        )]),
                    ),
                    ("m-allowed", plist::Value::Boolean(false)),
                ])),
                headers: vec![("x-set-apple-store-front".to_owned(), "143480-2,31".to_owned())],
            };
        }
        plist_response(
            plist_dict(vec![
                (
                    "action",
                    plist_dict(vec![(
                        "kind",
                        plist::Value::String("SetUserAndReset".to_owned()),
                    )]),
                ),
                ("m-allowed", plist::Value::Boolean(true)),
                (
                    "dsPersonId",
                    plist::Value::String("17741610157".to_owned()),
                ),
                (
                    "passwordToken",
                    plist::Value::String("tr-post-2fa".to_owned()),
                ),
            ]),
            vec![("x-set-apple-store-front", "143480-2,31")],
        )
    });
    let mut client = store_client(http, Arc::new(FakeSap::default()));
    let mut callback = || "654321".to_owned();
    let session = client
        .login(
            "user@example.com",
            "hunter2",
            Some(&mut callback),
            None,
            None,
        )
        .unwrap();
    assert_eq!(native_calls.load(Ordering::SeqCst), 3);
    let seen = client.http.seen();
    let p2 = parse_plist_body(&seen[2].body);
    let p3 = parse_plist_body(&seen[3].body);
    assert_eq!(plist_string(&p2, "password"), Some("hunter2654321"));
    assert_eq!(plist_string(&p3, "password"), Some("hunter2"));
    assert_eq!(seen[3].headers["X-Apple-Store-Front"], "143480-2,31");
    assert_eq!(session.password_token(), "tr-post-2fa");
}

#[test]
fn bootstrap_client_omits_amd_headers_and_provisioned_keeps_them() {
    let http = MockHttp::new(|_| plain_response(404, Vec::new()));
    let bootstrap = StoreClient::new(http)
        .with_guid("ABCDEF123456")
        .with_machine_id_header("")
        .with_otp_header(|| String::new());
    let headers = bootstrap.base_headers().unwrap();
    let lower: BTreeMap<String, String> = headers
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value.clone()))
        .collect();
    assert!(!lower.contains_key("x-apple-amd"));
    assert!(!lower.contains_key("x-apple-amd-m"));
    assert!(lower.keys().any(|key| key.ends_with("-store-front")));
    assert!(lower.contains_key("user-agent"));

    let profile = store_profile("4b83c5e60a33f2d6", &build_identity("4b83c5e60a33f2d6", &f2_from_android_id("4b83c5e60a33f2d6").unwrap(), "").unwrap().guid);
    let client = StoreClient::from_profile(
        MockHttp::new(|_| plain_response(404, Vec::new())),
        profile,
        None,
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap();
    let headers = client.base_headers().unwrap();
    let lower: BTreeMap<String, String> = headers
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value.clone()))
        .collect();
    assert!(lower.contains_key("x-apple-amd"));
    assert!(lower.contains_key("x-apple-amd-m"));
}

#[test]
fn native_sp_challenge_provisions_and_retries() {
    let bag = json!({
        "authenticateAccount": "https://auth.example/native",
        "amd-finish-provisioning": "https://auth.example/finish",
    });
    let native_calls = Arc::new(AtomicUsize::new(0));
    let calls = native_calls.clone();
    let http = MockHttp::new(move |call| {
        if call.url.contains("bag.xml") {
            return json_response(bag.clone());
        }
        if call.url.ends_with("/native") {
            let index = calls.fetch_add(1, Ordering::SeqCst) + 1;
            if index == 1 {
                return HttpResponse {
                    status: 200,
                    body: serde_json::to_vec(&json!({"customerMessage": "AMD-Action::SP"})).unwrap(),
                    headers: vec![
                        (
                            AMD_DATA_HEADER.to_owned(),
                            BASE64_STANDARD.encode([5u8; 347]),
                        ),
                        (AMD_ACTION_HEADER.to_owned(), "SP".to_owned()),
                    ],
                };
            }
            return json_response(json!({
                "m-allowed": true,
                "dsPersonId": "42",
                "passwordToken": "tok",
                "action": {"kind": "SetUserAndReset"},
            }));
        }
        panic!("unexpected url {}", call.url);
    });
    let android_id = "4b83c5e60a33f2d6";
    let f2 = f2_from_android_id(android_id).unwrap();
    let identity = build_identity(android_id, &f2, "").unwrap();
    let profile = store_profile(android_id, &identity.guid);
    let seen_spim = Arc::new(Mutex::new(0usize));
    let spim_slot = seen_spim.clone();
    let mut client = StoreClient::new(http)
        .with_guid(identity.guid.clone())
        .with_machine_id_header("")
        .with_otp_header(|| String::new())
        .with_signer(Box::new(FakeSapProxy(Arc::new(FakeSap::default()))))
        .with_clock(|| 1700000000.0)
        .with_user_agent("UA/Android")
        .with_protocol("android_amp")
        .with_provisioner(Box::new(move |spim, _result, _response| {
            *spim_slot.lock().unwrap() = spim.len();
            Ok(profile.clone())
        }));
    let session = client
        .login(
            "u@example.com",
            "pw",
            None,
            Some(&identity.guid),
            Some("android"),
        )
        .unwrap();
    assert_eq!(session.dsid(), "42");
    assert_eq!(native_calls.load(Ordering::SeqCst), 2);
    assert_eq!(*seen_spim.lock().unwrap(), 347);
    let seen = client.http.seen();
    let native_requests: Vec<&Recorded> = seen
        .iter()
        .filter(|call| call.url.ends_with("/native"))
        .collect();
    let lower_first: BTreeMap<String, String> = native_requests[0]
        .headers
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value.clone()))
        .collect();
    let lower_second: BTreeMap<String, String> = native_requests[1]
        .headers
        .iter()
        .map(|(key, value)| (key.to_lowercase(), value.clone()))
        .collect();
    assert!(!lower_first.contains_key("x-apple-amd"));
    assert!(lower_second.contains_key("x-apple-amd"));
    assert!(lower_second.contains_key("x-apple-amd-m"));
}

#[test]
fn normal_login_does_not_invoke_provisioner() {
    let store = Arc::new(FakeStore::new(false));
    let http = test_store_http(store);
    let profile = store_profile(
        "4b83c5e60a33f2d6",
        &build_identity(
            "4b83c5e60a33f2d6",
            &f2_from_android_id("4b83c5e60a33f2d6").unwrap(),
            "",
        )
        .unwrap()
        .guid,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let slot = calls.clone();
    let mut client = StoreClient::from_profile(
        http,
        profile,
        Some(Box::new(FakeSap::default())),
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap()
    .with_provisioner(Box::new(move |_spim, _result, _response| {
        slot.fetch_add(1, Ordering::SeqCst);
        Err(reprise_auth::Error::new("must not provision"))
    }));
    let session = client
        .login("u@example.com", "pw", None, None, Some("android"))
        .unwrap();
    assert_eq!(session.dsid(), "1234567");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn store_client_accepts_store_profile_and_rejects_gsa_profiles() {
    let profile = store_profile("4b83c5e60a33f2d6", "FEDCBA654321");
    let client = StoreClient::from_profile(
        MockHttp::new(|_| plain_response(404, Vec::new())),
        profile.clone(),
        None,
        Some(Box::new(|| 1700000000.0)),
    )
    .unwrap();
    assert_eq!(client.guid, "FEDCBA654321");
    assert_eq!(client.machine_id_header, profile.machine_id_header());
    assert!(client.profile.is_some());

    for secondary_size in [384usize, 400] {
        let gsa = DeviceProfile::new(
            "4b83c5e60a33f2d6",
            "112233445566",
            StateBody {
                profile: PROFILE_GRANDSLAM,
                profile_data: vec![0u8; 60],
                secondary: vec![0u8; secondary_size],
                encrypted_seed: vec![0u8; 32],
                extra_data: vec![0u8; 8],
                option: None,
            },
        );
        let error = StoreClient::from_profile(
            MockHttp::new(|_| plain_response(404, Vec::new())),
            gsa.clone(),
            None,
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            error.contains("Store login requires a store device profile"),
            "{error}"
        );
        assert!(error.contains("GSA"), "{error}");
        assert!(error.contains(&format!("{secondary_size}B")), "{error}");
        let validate = validate_store_profile(&gsa).unwrap_err().to_string();
        assert!(validate.contains("--store-state"), "{validate}");
    }
}
