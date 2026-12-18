use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use num_bigint::BigUint;
use reprise_auth::adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use reprise_auth::adi_windows::windows_machine_guid;
use reprise_auth::profile::{DeviceProfile, GSA_LOOKUP};
use reprise_auth::sap_driver::sap_content_type;
use reprise_auth::store::StoreSigner;
use reprise_auth::windows_session::{
    build_windows_gsa_headers, build_windows_store_headers, encode_number, establish_windows_session,
    group_prime, hmac_sha256, login_windows_store_with_pet, open_windows_sap_session,
    password_key, request_windows_store, sha256_parts, validate_windows_profile,
    WindowsGrandSlamClient, WindowsLoginOutcome, CPD_KEYS, TRUSTED_DEVICE, WINDOWS_BAG_URL,
    WINDOWS_CLIENT_APPLICATION, WINDOWS_DEFAULT_TZ, WINDOWS_SAP_DEVICE_TYPE, WINDOWS_USER_AGENT,
};
use reprise_crypto::aescrypto::aes256_cbc_encrypt_nopad;
use reprise_net::{HttpGet, HttpError, HttpPost, HttpResponse};
use sha1::{Digest, Sha1};
use sha2::Sha256;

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

fn fixed_clock() -> reprise_auth::windows_session::WindowsClock {
    Arc::new(|| 1_700_000_000.0)
}

fn plist_dict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    let mut dict = plist::Dictionary::new();
    for (key, value) in pairs {
        dict.insert(key.to_owned(), value);
    }
    plist::Value::Dictionary(dict)
}

fn plist_xml(value: &plist::Value) -> Vec<u8> {
    let mut out = Vec::new();
    plist::to_writer_xml(&mut out, value).unwrap();
    out
}

fn plist_response(value: plist::Value, headers: Vec<(&str, &str)>) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: plist_xml(&value),
        headers: headers
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
    }
}

fn parse_plist(body: &[u8]) -> plist::Value {
    plist::Value::from_reader(std::io::Cursor::new(body)).unwrap()
}

fn plist_data<'a>(value: &'a plist::Value, key: &str) -> &'a [u8] {
    match value.as_dictionary().unwrap().get(key).unwrap() {
        plist::Value::Data(bytes) => bytes,
        other => panic!("{key} is not data: {other:?}"),
    }
}

fn plist_str<'a>(value: &'a plist::Value, key: &str) -> &'a str {
    value
        .as_dictionary()
        .unwrap()
        .get(key)
        .and_then(|value| value.as_string())
        .unwrap_or_else(|| panic!("{key} is not a string"))
}

fn make_store_profile() -> DeviceProfile {
    let state = StateBody {
        profile: PROFILE_STORE,
        profile_data: (0..60).map(|i| i as u8).collect(),
        secondary: (0..272).map(|i| ((i * 7) & 0xFF) as u8).collect(),
        encrypted_seed: (0..32).map(|i| i as u8).collect(),
        extra_data: vec![0u8; 8],
        option: None,
    };
    DeviceProfile {
        android_id: "0123456789abcdef".to_owned(),
        guid: "A".repeat(111),
        state,
        storefront: "143441-1,29".to_owned(),
        store_guid: "FEDCBA654321".to_owned(),
        device_id: "11111111-2222-3333-4444-555555555555".to_owned(),
        local_user_hash: String::new(),
        routing_info: String::new(),
        platform_name: "store".to_owned(),
        agent: String::new(),
    }
}

fn make_windows_profile() -> DeviceProfile {
    let hw: [u8; 20] = Sha1::digest(b"win-test-hw").into();
    let state = StateBody {
        profile: PROFILE_GRANDSLAM,
        profile_data: (0..60).map(|i| ((i + 1) & 0xFF) as u8).collect(),
        secondary: (0..208).map(|i| ((i * 11 + 3) & 0xFF) as u8).collect(),
        encrypted_seed: (0..32).map(|i| ((i * 5) & 0xFF) as u8).collect(),
        extra_data: vec![0u8; 8],
        option: None,
    };
    let lu: String = Sha256::digest(b"win-lu")
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    DeviceProfile {
        android_id: String::new(),
        guid: windows_machine_guid(Some(&hw)),
        state,
        storefront: "143441-1,29".to_owned(),
        store_guid: String::new(),
        device_id: "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE".to_owned(),
        local_user_hash: lu,
        routing_info: "17106176".to_owned(),
        platform_name: "windows".to_owned(),
        agent: String::new(),
    }
}

fn srp_server_step(
    email: &str,
    password: &str,
    salt: &[u8],
    iterations: u32,
    protocol: &str,
    a_pub: &[u8],
    b_priv: &[u8],
) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let modulus = group_prime();
    let encoded_modulus = encode_number(modulus);
    let mut padded_generator = vec![0u8; encoded_modulus.len()];
    if let Some(last) = padded_generator.last_mut() {
        *last = 2;
    }
    let multiplier =
        BigUint::from_bytes_be(&sha256_parts(&[&encoded_modulus, &padded_generator]));
    let derived = password_key(password, salt, iterations, protocol == "s2k_fo").unwrap();
    let password_hash = sha256_parts(&[b":", &derived]);
    let exponent = BigUint::from_bytes_be(&sha256_parts(&[salt, &password_hash]));
    let verifier = BigUint::from(2u32).modpow(&exponent, modulus);
    let b_int = BigUint::from_bytes_be(b_priv);
    let b_pub = (&multiplier * &verifier + BigUint::from(2u32).modpow(&b_int, modulus)) % modulus;
    let encoded_server = encode_number(&b_pub);
    let a_int = BigUint::from_bytes_be(a_pub);
    let encoded_client = encode_number(&a_int);
    let scrambling =
        BigUint::from_bytes_be(&sha256_parts(&[&encoded_client, &encoded_server]));
    let shared_base = (&a_int * verifier.modpow(&scrambling, modulus)) % modulus;
    let premaster = shared_base.modpow(&b_int, modulus);
    let session_key = sha256_parts(&[&encode_number(&premaster)]);
    let group_hash = sha256_parts(&[&encoded_modulus]);
    let generator_hash = sha256_parts(&[&padded_generator]);
    let mixed: Vec<u8> = group_hash
        .iter()
        .zip(generator_hash.iter())
        .map(|(left, right)| left ^ right)
        .collect();
    let user_hash = sha256_parts(&[email.as_bytes()]);
    let expected_m1 = sha256_parts(&[
        &mixed,
        &user_hash,
        salt,
        &encoded_client,
        &encoded_server,
        &session_key,
    ]);
    let m2 = sha256_parts(&[&encoded_client, &expected_m1, &session_key]);
    (
        encoded_server,
        expected_m1.to_vec(),
        m2.to_vec(),
        session_key.to_vec(),
    )
}

fn encrypt_spd(session: &plist::Value, session_key: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    session.to_writer_xml(&mut raw).unwrap();
    let pad = 16 - (raw.len() % 16);
    raw.extend(std::iter::repeat(pad as u8).take(pad));
    let cipher_key = hmac_sha256(session_key, b"extra data key:");
    let iv = hmac_sha256(session_key, b"extra data iv:");
    aes256_cbc_encrypt_nopad(&cipher_key, &iv[..16], &raw).unwrap()
}

struct FakeSap {
    bodies: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl FakeSap {
    fn new() -> Self {
        Self {
            bodies: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl StoreSigner for FakeSap {
    fn sign(&self, body: &[u8]) -> reprise_auth::Result<Vec<u8>> {
        self.bodies.lock().unwrap().push(body.to_vec());
        Ok(b"SIG:WIN".to_vec())
    }
}

#[test]
fn sap_content_type_and_open_windows_sap() {
    assert_eq!(sap_content_type("windows"), Some("application/x-plist"));
    let container = std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sap_cert_container.bin"),
    )
    .unwrap();
    let http = MockHttp::new(move |request| {
        if request.method == "GET" {
            plist_response(
                plist_dict(vec![(
                    "sign-sap-setup-cert",
                    plist::Value::Data(container.clone()),
                )]),
                Vec::new(),
            )
        } else {
            HttpResponse {
                status: 500,
                body: Vec::new(),
                headers: Vec::new(),
            }
        }
    });
    let bag = serde_json::json!({
        "sign-sap-setup-cert": "https://sap.example/cert",
        "sign-sap-setup": "https://sap.example/setup",
    });
    let error = open_windows_sap_session(
        &http,
        &bag,
        WINDOWS_USER_AGENT,
        Some(WINDOWS_CLIENT_APPLICATION),
        None,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("SAP setup HTTP 500"), "{error}");
    let seen = http.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, "GET");
    assert_eq!(seen[1].method, "POST");
    assert_eq!(seen[1].headers["Content-Type"], "application/x-plist");
    assert_eq!(seen[1].headers["User-Agent"], WINDOWS_USER_AGENT);
    assert_eq!(
        seen[1].headers["X-Apple-Client-Application"],
        WINDOWS_CLIENT_APPLICATION
    );
    assert_eq!(WINDOWS_SAP_DEVICE_TYPE, 1);
}

#[test]
fn validate_and_header_alignment() {
    let mut win = make_windows_profile();
    let store = make_store_profile();
    validate_windows_profile(&win).unwrap();
    assert!(validate_windows_profile(&store).is_err());
    let android_gsa = DeviceProfile {
        android_id: "abc".to_owned(),
        guid: "g".to_owned(),
        state: StateBody {
            profile: PROFILE_GRANDSLAM,
            profile_data: vec![0; 60],
            secondary: vec![0; 384],
            encrypted_seed: vec![0; 32],
            extra_data: vec![0; 8],
            option: None,
        },
        ..win.clone()
    };
    assert!(validate_windows_profile(&android_gsa).is_err());

    let builder = build_windows_gsa_headers(&win, Some(fixed_clock())).unwrap();
    let headers = builder().unwrap();
    for key in CPD_KEYS {
        assert!(headers.get(key).map(|value| !value.is_empty()).unwrap_or(false), "empty header {key}");
    }
    assert_eq!(headers["X-Apple-Locale"], "en_US");
    assert_eq!(
        headers["X-Apple-I-MD-LU"],
        win.local_user_hash.to_uppercase()
    );
    assert_eq!(headers["X-Apple-I-MD-LU"].len(), 64);
    assert!(!headers.contains_key("X-Apple-I-Locale"));
    let otp_raw = BASE64_STANDARD.decode(&headers["X-Apple-I-MD"]).unwrap();
    assert_eq!(otp_raw.len(), 28);
    let suffix = u32::from_be_bytes(otp_raw[otp_raw.len() - 4..].try_into().unwrap());
    assert_eq!(suffix, 2);

    let store_headers = build_windows_store_headers(
        &win,
        Some(&fixed_clock()),
        false,
        Some(WINDOWS_DEFAULT_TZ),
        Some("zh-cn"),
    )
    .unwrap();
    assert!(store_headers.contains_key("X-Apple-I-MD"));
    assert!(store_headers.contains_key("X-Apple-I-MD-M"));
    assert!(store_headers.contains_key("X-Apple-I-MD-RINFO"));
    assert!(!store_headers.contains_key("X-Mme-Device-Id"));
    assert_eq!(store_headers["X-Apple-Tz"], "28800");
    assert_eq!(store_headers["Accept-Language"], "zh-cn");
    let full_headers = build_windows_store_headers(
        &win,
        Some(&fixed_clock()),
        true,
        None,
        None,
    )
    .unwrap();
    assert!(full_headers.contains_key("X-Mme-Device-Id"));
    assert!(full_headers.contains_key("X-MMe-Client-Info"));
    assert!(full_headers.contains_key("X-Apple-I-MD-LU"));
    assert!(!full_headers.contains_key("X-Apple-Tz"));

    win.state.secondary.truncate(100);
    assert!(validate_windows_profile(&win).is_err());
}

#[test]
fn gsa_srp_login_and_two_factor_challenge_flow() {
    let win = make_windows_profile();
    let email = "user@example.invalid";
    let password = "sample-password-123";
    let salt = vec![0x11u8; 16];
    let b_priv = vec![0x22u8; 32];

    struct State {
        verified: bool,
        m1: Vec<u8>,
        m2: Vec<u8>,
        sk: Vec<u8>,
        calls: Vec<Recorded>,
    }
    let state = Arc::new(Mutex::new(State {
        verified: false,
        m1: Vec::new(),
        m2: Vec::new(),
        sk: Vec::new(),
        calls: Vec::new(),
    }));
    let handler_state = state.clone();
    let http = MockHttp::new(move |request| {
        handler_state.lock().unwrap().calls.push(request.clone());
        if request.url == GSA_LOOKUP {
            return plist_response(
                plist_dict(vec![(
                    "urls",
                    plist_dict(vec![
                        (
                            "gsService",
                            plist::Value::String("https://gsa.example/gs".to_owned()),
                        ),
                        (
                            "trustedDeviceSecondaryAuth",
                            plist::Value::String("https://gsa.example/2fa/trigger".to_owned()),
                        ),
                        (
                            "validateCode",
                            plist::Value::String("https://gsa.example/2fa/validate".to_owned()),
                        ),
                    ]),
                )]),
                Vec::new(),
            );
        }
        if request.url == "https://gsa.example/gs" {
            let body = parse_plist(&request.body);
            let req = body.as_dictionary().unwrap().get("Request").unwrap();
            let cpd = req.as_dictionary().unwrap().get("cpd").unwrap().as_dictionary().unwrap();
            for key in CPD_KEYS {
                assert!(
                    cpd.get(key).and_then(|value| value.as_string()).map(|value| !value.is_empty()).unwrap_or(false),
                    "missing cpd key {key}"
                );
            }
            let op = plist_str(req, "o");
            if op == "init" {
                let a_pub = plist_data(req, "A2k");
                let (b_pub, m1, m2, sk) =
                    srp_server_step(email, password, &salt, 2000, "s2k_fo", a_pub, &b_priv);
                {
                    let mut state = handler_state.lock().unwrap();
                    state.m1 = m1;
                    state.m2 = m2;
                    state.sk = sk;
                }
                return plist_response(
                    plist_dict(vec![(
                        "Response",
                        plist_dict(vec![
                            ("Status", plist_dict(vec![("ec", 0.into())])),
                            ("B", plist::Value::Data(b_pub)),
                            ("s", plist::Value::Data(salt.clone())),
                            ("i", 2000.into()),
                            ("sp", plist::Value::String("s2k_fo".to_owned())),
                            ("c", plist::Value::String("chal-1".to_owned())),
                        ]),
                    )]),
                    Vec::new(),
                );
            }
            {
                let state = handler_state.lock().unwrap();
                assert_eq!(plist_data(req, "M1"), state.m1.as_slice());
                let session = if !state.verified {
                    plist_dict(vec![
                        ("adsid", plist::Value::String("001234-adsid".to_owned())),
                        ("GsIdmsToken", plist::Value::String("gs-idms-tok".to_owned())),
                        ("status-code", 409.into()),
                    ])
                } else {
                    plist_dict(vec![
                        ("adsid", plist::Value::String("001234-adsid".to_owned())),
                        ("DsPrsId", plist::Value::String("987654321".to_owned())),
                        (
                            "t",
                            plist_dict(vec![(
                                "com.apple.gs.idms.pet",
                                plist_dict(vec![(
                                    "token",
                                    plist::Value::String("PET-TOKEN-TEST".to_owned()),
                                )]),
                            )]),
                        ),
                    ])
                };
                let spd = encrypt_spd(&session, &state.sk);
                let response = if !state.verified {
                    plist_dict(vec![
                        (
                            "Status",
                            plist_dict(vec![
                                ("ec", 0.into()),
                                ("au", plist::Value::String("trustedDeviceSecondaryAuth".to_owned())),
                                ("hsc", 409.into()),
                            ]),
                        ),
                        ("M2", plist::Value::Data(state.m2.clone())),
                        ("spd", plist::Value::Data(spd)),
                    ])
                } else {
                    plist_dict(vec![
                        ("Status", plist_dict(vec![("ec", 0.into())])),
                        ("M2", plist::Value::Data(state.m2.clone())),
                        ("spd", plist::Value::Data(spd)),
                    ])
                };
                return plist_response(
                    plist_dict(vec![("Response", response)]),
                    Vec::new(),
                );
            }
        }
        if request.url == "https://gsa.example/2fa/trigger" {
            return plist_response(
                plist_dict(vec![(
                    "Status",
                    plist_dict(vec![("ec", 0.into())]),
                )]),
                Vec::new(),
            );
        }
        if request.url == "https://gsa.example/2fa/validate" {
            assert_eq!(request.headers.get("security-code").map(String::as_str), Some("654321"));
            handler_state.lock().unwrap().verified = true;
            return plist_response(
                plist_dict(vec![(
                    "Status",
                    plist_dict(vec![("ec", 0.into())]),
                )]),
                Vec::new(),
            );
        }
        panic!("unexpected url {}", request.url);
    });

    let mut client =
        WindowsGrandSlamClient::new(&http, &win, Some(fixed_clock()), None).unwrap();
    let outcome = client.login(email, password, None, None, true).unwrap();
    let challenge = match outcome {
        WindowsLoginOutcome::Challenge(challenge) => challenge,
        other => panic!("expected challenge, got {other:?}"),
    };
    assert_eq!(challenge.channel, TRUSTED_DEVICE);
    assert!(challenge.already_sent);
    assert!(state
        .lock()
        .unwrap()
        .calls
        .iter()
        .any(|call| call.url == "https://gsa.example/2fa/trigger"));

    client
        .submit_trusted_device_code(&challenge.session, "654 321")
        .unwrap();
    let result = match client.login(email, password, None, None, true).unwrap() {
        WindowsLoginOutcome::Authenticated(result) => result,
        other => panic!("expected authenticated, got {other:?}"),
    };
    assert_eq!(result.dsid, "987654321");
    assert_eq!(result.pet, "PET-TOKEN-TEST");
}

#[test]
fn login_windows_store_with_pet_and_dual_header_request() {
    let win = make_windows_profile();
    let store = make_store_profile();
    let http = MockHttp::new(|request| {
        if request.url == WINDOWS_BAG_URL {
            return plist_response(
                plist_dict(vec![
                    ("storeFrontId", plist::Value::String("143462".to_owned())),
                    (
                        "storefront-header-suffix",
                        plist::Value::String("-9,42".to_owned()),
                    ),
                    (
                        "authenticateAccount",
                        plist::Value::String("https://auth.example/auth/v1/native".to_owned()),
                    ),
                    (
                        "sign-sap-setup-cert",
                        plist::Value::String("https://sap.example/cert".to_owned()),
                    ),
                    (
                        "sign-sap-setup",
                        plist::Value::String("https://sap.example/setup".to_owned()),
                    ),
                ]),
                Vec::new(),
            );
        }
        if request.url == "https://auth.example/auth/v1/native/fast" {
            return plist_response(
                plist_dict(vec![
                    ("status", 0.into()),
                    ("dsPersonId", plist::Value::String("987654321".to_owned())),
                    (
                        "passwordToken",
                        plist::Value::String("STORE-TOKEN-WIN".to_owned()),
                    ),
                ]),
                vec![
                    ("x-set-apple-store-front", "143462-9,42"),
                    ("Set-Cookie", "itspod=42; Domain=.example; Path=/"),
                ],
            );
        }
        if request.url == "https://play.example/fps" {
            return HttpResponse {
                status: 200,
                body: b"{\"status\":0}".to_vec(),
                headers: Vec::new(),
            };
        }
        panic!("unexpected {} {}", request.method, request.url);
    });
    let sap = FakeSap::new();
    let signed = sap.bodies.clone();
    let (mut client, mut session) = login_windows_store_with_pet(
        &http,
        &store,
        &win,
        "user@example.invalid",
        "987654321",
        "PET-TOKEN-TEST",
        Some(Box::new(sap)),
        None,
        Some(fixed_clock()),
        None,
        WINDOWS_USER_AGENT,
        WINDOWS_BAG_URL,
        Some(WINDOWS_DEFAULT_TZ),
        true,
        Some(WINDOWS_CLIENT_APPLICATION),
        None,
        None,
    )
    .unwrap();
    assert_eq!(session.dsid(), "987654321");
    assert_eq!(session.password_token(), "STORE-TOKEN-WIN");
    assert_eq!(session.storefront, "143462-9,42");
    assert_eq!(session.guid, win.guid);
    assert_eq!(session.guid.len(), 62);
    assert!(!signed.lock().unwrap().is_empty());

    let seen = http.seen();
    let bag_headers = &seen[0].headers;
    assert_eq!(bag_headers["User-Agent"], WINDOWS_USER_AGENT);
    assert!(bag_headers.contains_key("X-Apple-I-MD"));
    assert!(bag_headers.contains_key("X-Apple-I-MD-M"));
    assert!(bag_headers.contains_key("X-Apple-I-MD-RINFO"));

    let auth = seen
        .iter()
        .find(|call| call.url == "https://auth.example/auth/v1/native/fast")
        .unwrap();
    let auth_body = parse_plist(&auth.body);
    assert_eq!(plist_str(&auth_body, "password"), "PET-TOKEN-TEST");
    assert_eq!(plist_str(&auth_body, "guid"), win.guid);
    assert_eq!(plist_str(&auth_body, "appleId"), "user@example.invalid");
    assert_eq!(auth_body.as_dictionary().unwrap().get("createSession"), Some(&plist::Value::Boolean(true)));
    let auth_headers = &auth.headers;
    assert_eq!(auth_headers["X-DSID"], "987654321");
    for key in [
        "X-Apple-AMD",
        "X-Apple-AMD-M",
        "X-Apple-I-MD",
        "X-Apple-I-MD-M",
        "X-Apple-ActionSignature",
    ] {
        assert!(auth_headers.contains_key(key), "missing {key}");
    }
    assert_eq!(
        auth_headers["X-Apple-Client-Application"],
        WINDOWS_CLIENT_APPLICATION
    );
    assert!(!auth_headers.contains_key("X-Mme-Device-Id"));
    assert!(!auth_headers.contains_key("X-Apple-Store-Front"));

    let mut extra = BTreeMap::new();
    extra.insert(
        "Content-Type".to_owned(),
        "application/json; charset=utf-8".to_owned(),
    );
    let clock = fixed_clock();
    let resp = request_windows_store(
        &mut client,
        &mut session,
        &win,
        "https://play.example/fps",
        b"{}",
        "POST",
        Some(&extra),
        Some(&clock),
        false,
        Some(WINDOWS_DEFAULT_TZ),
        Some("zh-cn"),
    )
    .unwrap();
    assert_eq!(resp.status, 200);
    let fps = http
        .seen()
        .into_iter()
        .find(|call| call.url == "https://play.example/fps")
        .unwrap();
    let fps_headers = fps.headers;
    for key in [
        "X-Apple-AMD",
        "X-Apple-AMD-M",
        "X-Apple-I-MD",
        "X-Apple-I-MD-M",
        "X-Apple-I-MD-RINFO",
        "X-Dsid",
        "X-Token",
        "X-Apple-Store-Front",
        "Cookie",
    ] {
        assert!(fps_headers.contains_key(key), "missing {key}");
    }
    assert_eq!(fps_headers["User-Agent"], WINDOWS_USER_AGENT);
    assert!(!fps_headers.contains_key("X-Apple-ActionSignature"));
    assert!(fps_headers["Cookie"].contains("itspod=42"));
}

fn common_lookup_and_gsa(
    state: Arc<Mutex<(Vec<u8>, Vec<u8>, Vec<u8>, bool)>>,
    lookup_counter: Option<Arc<Mutex<usize>>>,
) -> MockHttp {
    let email = "user@example.invalid";
    let password = "sample-password-123";
    let salt = vec![0x33u8; 16];
    let b_priv = vec![0x44u8; 32];
    MockHttp::new(move |request| {
        if request.url == GSA_LOOKUP {
            if let Some(counter) = &lookup_counter {
                *counter.lock().unwrap() += 1;
            }
            return plist_response(
                plist_dict(vec![(
                    "urls",
                    plist_dict(vec![
                        (
                            "midStartProvisioning",
                            plist::Value::String("https://gsa.example/start".to_owned()),
                        ),
                        (
                            "midFinishProvisioning",
                            plist::Value::String("https://gsa.example/finish".to_owned()),
                        ),
                        (
                            "gsService",
                            plist::Value::String("https://gsa.example/gs".to_owned()),
                        ),
                    ]),
                )]),
                Vec::new(),
            );
        }
        if request.url == "https://gsa.example/gs" {
            let body = parse_plist(&request.body);
            let req = body.as_dictionary().unwrap().get("Request").unwrap();
            if plist_str(req, "o") == "init" {
                let (b_pub, m1, m2, sk) = srp_server_step(
                    email,
                    password,
                    &salt,
                    1000,
                    "s2k",
                    plist_data(req, "A2k"),
                    &b_priv,
                );
                {
                    let mut state = state.lock().unwrap();
                    state.0 = m1;
                    state.1 = m2;
                    state.2 = sk;
                }
                return plist_response(
                    plist_dict(vec![(
                        "Response",
                        plist_dict(vec![
                            ("Status", plist_dict(vec![("ec", 0.into())])),
                            ("B", plist::Value::Data(b_pub)),
                            ("s", plist::Value::Data(salt.clone())),
                            ("i", 1000.into()),
                            ("sp", plist::Value::String("s2k".to_owned())),
                            ("c", plist::Value::String("c1".to_owned())),
                        ]),
                    )]),
                    Vec::new(),
                );
            }
            let state = state.lock().unwrap();
            assert_eq!(plist_data(req, "M1"), state.0.as_slice());
            let session = if state.3 {
                plist_dict(vec![
                    ("adsid", plist::Value::String("001234-adsid".to_owned())),
                    ("DsPrsId", plist::Value::String("555666777".to_owned())),
                    (
                        "t",
                        plist_dict(vec![(
                            "com.apple.gs.idms.pet",
                            plist_dict(vec![(
                                "token",
                                plist::Value::String("PET-OK".to_owned()),
                            )]),
                        )]),
                    ),
                ])
            } else {
                plist_dict(vec![
                    ("adsid", plist::Value::String("001234-adsid".to_owned())),
                    ("DsPrsId", plist::Value::String("555666777".to_owned())),
                    (
                        "t",
                        plist_dict(vec![(
                            "com.apple.gs.idms.pet",
                            plist_dict(vec![(
                                "token",
                                plist::Value::String("PET-OK".to_owned()),
                            )]),
                        )]),
                    ),
                ])
            };
            let spd = encrypt_spd(&session, &state.2);
            return plist_response(
                plist_dict(vec![(
                    "Response",
                    plist_dict(vec![
                        ("Status", plist_dict(vec![("ec", 0.into())])),
                        ("M2", plist::Value::Data(state.1.clone())),
                        ("spd", plist::Value::Data(spd)),
                    ]),
                )]),
                Vec::new(),
            );
        }
        if request.url == WINDOWS_BAG_URL {
            return plist_response(
                plist_dict(vec![
                    ("storeFrontId", plist::Value::String("143462".to_owned())),
                    (
                        "authenticateAccount",
                        plist::Value::String("https://auth.example/auth/v1/native".to_owned()),
                    ),
                    (
                        "sign-sap-setup-cert",
                        plist::Value::String("https://sap.example/cert".to_owned()),
                    ),
                    (
                        "sign-sap-setup",
                        plist::Value::String("https://sap.example/setup".to_owned()),
                    ),
                ]),
                Vec::new(),
            );
        }
        if request.url == "https://auth.example/auth/v1/native/fast" {
            return plist_response(
                plist_dict(vec![
                    ("status", 0.into()),
                    ("dsPersonId", plist::Value::String("555666777".to_owned())),
                    ("passwordToken", plist::Value::String("TOK".to_owned())),
                ]),
                Vec::new(),
            );
        }
        panic!("unexpected url {}", request.url);
    })
}

#[test]
fn establish_windows_session_shares_single_lookup() {
    let win = make_windows_profile();
    let store = make_store_profile();
    let lookup_counter = Arc::new(Mutex::new(0usize));
    let state = Arc::new(Mutex::new((Vec::new(), Vec::new(), Vec::new(), false)));
    let http = common_lookup_and_gsa(state, Some(lookup_counter.clone()));
    let sap = FakeSap::new();
    let bundle = establish_windows_session(
        &http,
        &store,
        "user@example.invalid",
        "sample-password-123",
        Some(&win),
        Some(fixed_clock()),
        None,
        None,
        None,
        WINDOWS_USER_AGENT,
        WINDOWS_BAG_URL,
        Some(WINDOWS_DEFAULT_TZ),
        true,
        Some(Box::new(sap)),
    )
    .unwrap();
    assert_eq!(*lookup_counter.lock().unwrap(), 1);
    assert_eq!(bundle.store_session.dsid(), "555666777");
    assert_eq!(bundle.gsa.pet, "PET-OK");
}

#[test]
fn login_windows_store_legacy_native_mode_opt_out() {
    let win = make_windows_profile();
    let store = make_store_profile();
    let http = MockHttp::new(|request| {
        if request.url == "https://auth.example/auth/v1/native" {
            return plist_response(
                plist_dict(vec![
                    ("status", 0.into()),
                    ("dsPersonId", plist::Value::String("987654321".to_owned())),
                    ("passwordToken", plist::Value::String("TOK-LEG".to_owned())),
                ]),
                Vec::new(),
            );
        }
        panic!("unexpected {} {}", request.method, request.url);
    });
    let bag = serde_json::json!({
        "storeFrontId": "143462",
        "storefront-header-suffix": "-9,42",
        "sign-sap-setup-cert": "https://sap.example/cert",
        "sign-sap-setup": "https://sap.example/v1/signSapSetup",
        "authenticateAccount": "https://auth.example/auth/v1/native",
    });
    let sap = FakeSap::new();
    let (_, session) = login_windows_store_with_pet(
        &http,
        &store,
        &win,
        "user@example.invalid",
        "987654321",
        "PET-TOKEN-TEST",
        Some(Box::new(sap)),
        Some(bag),
        Some(fixed_clock()),
        None,
        WINDOWS_USER_AGENT,
        WINDOWS_BAG_URL,
        Some(WINDOWS_DEFAULT_TZ),
        false,
        Some(WINDOWS_CLIENT_APPLICATION),
        None,
        None,
    )
    .unwrap();
    assert_eq!(session.password_token(), "TOK-LEG");
    let seen = http.seen();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].headers.contains_key("X-Apple-Client-Application"));
    assert!(seen[0].headers.contains_key("X-Mme-Device-Id"));
    let body = parse_plist(&seen[0].body);
    assert_eq!(plist_str(&body, "why"), "signIn");
    assert_eq!(plist_str(&body, "attempt"), "1");
    assert_eq!(plist_str(&body, "createSession"), "true");
}
