use std::collections::BTreeMap;
use std::sync::Mutex;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reprise_auth::adi_core::{aes_block_decrypt, aes_block_encrypt};

use reprise_auth::identity::{
    android_client_info, android_user_agent, build_identity, f2_from_android_id,
    store_guid_from_android_id,
};
use reprise_auth::profile::{provision_store, provision_windows_device, GSA_LOOKUP, STORE_BAG_URL};
use reprise_auth::provisioning::{
    compute_end_packet_tag, decode_response_key, decode_spim_material, derive_end_payload_key,
    PTM_MARKER,
};
use reprise_auth::provisioning_messages::BodyEntropy;
use reprise_auth::provisioning_session::{
    hardware_tag, parse_end_parameters, parse_start_parameters, read_challenge_fields,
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

    fn take_seen(&self) -> Vec<Recorded> {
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

fn fixtures() -> Value {
    serde_json::from_str(include_str!("fixtures/provisioning_vectors.json")).unwrap()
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

fn plist_dict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    let mut dict = plist::Dictionary::new();
    for (key, value) in pairs {
        dict.insert(key.to_owned(), value);
    }
    plist::Value::Dictionary(dict)
}

fn status_ok() -> plist::Value {
    plist_dict(vec![(
        "Status",
        plist_dict(vec![("ec", plist::Value::Integer(0i64.into()))]),
    )])
}

fn to_plist_xml(value: &plist::Value) -> Vec<u8> {
    let mut out = Vec::new();
    plist::to_writer_xml(&mut out, value).unwrap();
    out
}

fn read_plist_body(body: &[u8]) -> plist::Value {
    plist::from_reader(std::io::Cursor::new(body)).unwrap()
}


fn json_response(value: Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: serde_json::to_vec(&value).unwrap(),
        headers: Vec::new(),
}
}

fn xml_response(value: plist::Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        body: to_plist_xml(&value),
        headers: Vec::new(),
}
}

fn entropy_from_fixture(session: &Value) -> BodyEntropy {
    let raw = unhex(session["entropy"].as_str().unwrap());
    assert_eq!(raw.len(), 84);
    BodyEntropy {
        session_random: raw[..32].to_vec(),
        first_nonce: raw[32..52].to_vec(),
        second_nonce: raw[52..72].to_vec(),
        padding: raw[72..84].to_vec(),
    }
}

#[test]
fn provision_store_runs_bag_lookup_start_finish_and_builds_profile() {
    let fixture = fixtures();
    let session = &fixture["session"];
    let store_fixture = &session["store"];
    let spim = unhex(session["challenge"].as_str().unwrap());
    let ptm = unhex(store_fixture["ptm"].as_str().unwrap());
    let trust_key = unhex(session["trust_key"].as_str().unwrap());
    let entropy = entropy_from_fixture(session);
    let hardware: [u8; 20] = unhex(session["hardware_hash"].as_str().unwrap())
        .try_into()
        .unwrap();

    let android_id = "4b83c5e60a33f2d6";
    let f2 = f2_from_android_id(android_id).unwrap();
    let identity = build_identity(android_id, &f2, "").unwrap();
    let expected_agent = android_user_agent(android_id);
    let expected_client_info = android_client_info(android_id);
    let expected_store_guid = store_guid_from_android_id(android_id);

    let http = MockHttp::new(move |call| match (call.method, call.url.as_str()) {
        ("GET", STORE_BAG_URL) => json_response(json!({
            "urlBag": {
                "amd-finish-provisioning": "https://auth.example/finish"
            }
        })),
        ("GET", GSA_LOOKUP) => json_response(json!({
            "urls": {"midStartProvisioning": "https://gsd.example/start"}
        })),
        ("POST", "https://gsd.example/start") => xml_response(plist_dict(vec![(
            "Response",
            plist_dict(vec![
                ("Status", status_ok()),
                ("spim", plist::Value::String(BASE64_STANDARD.encode(&spim))),
            ]),
        )])),
        ("POST", "https://auth.example/finish") => xml_response(plist_dict(vec![
            (
                "transportKey",
                plist::Value::String(BASE64_STANDARD.encode(&trust_key)),
            ),
            (
                "settingInfo",
                plist::Value::String(BASE64_STANDARD.encode(&ptm)),
            ),
        ])),
        (method, url) => panic!("unexpected {method} {url}"),
    });

    let profile = provision_store(
        &http,
        &identity,
        1700000000.0,
        Some(hardware),
        Some(entropy),
        "143465-2,29",
        None,
        None,
    )
    .unwrap();

    let seen = http.take_seen();
    assert_eq!(
        seen.iter()
            .map(|call| (call.method, call.url.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("GET", STORE_BAG_URL),
            ("GET", GSA_LOOKUP),
            ("POST", "https://gsd.example/start"),
            ("POST", "https://auth.example/finish"),
        ]
    );
    let (_, _, bag_headers) = (&seen[0].method, &seen[0].url, &seen[0].headers);
    assert_eq!(bag_headers["User-Agent"], expected_agent);
    assert_eq!(bag_headers["Accept-Language"], "zh-CN");
    assert_eq!(bag_headers["Content-Type"], "application/x-apple-plist");
    let finish_headers = &seen[3].headers;
    assert_eq!(finish_headers["User-Agent"], expected_agent);
    assert_eq!(finish_headers["Accept-Language"], "zh-CN");
    for call in [&seen[1], &seen[2]] {
        let headers = &call.headers;
        assert_eq!(headers["User-Agent"], "AppleMusic/6.0");
        assert_eq!(headers["X-Apple-Client-App-Name"], "Music");
        assert_eq!(headers["X-MMe-Client-Info"], expected_client_info);
        assert_eq!(headers["X-Mme-Device-Id"], identity.device_id);
        assert_eq!(headers["X-Apple-I-MD-LU"], expected_lu(&identity.device_id));
        assert_eq!(headers["X-Apple-Locale"], "zh_CN");
        assert_eq!(headers["X-Apple-I-TimeZone"], "Asia/Shanghai");
    }

    let finish_plist = read_plist_body(&seen[3].body);
    let finish_dict = finish_plist.as_dictionary().unwrap();
    let client_data = BASE64_STANDARD
        .decode(finish_dict["clientData"].as_string().unwrap())
        .unwrap();
    assert_eq!(client_data.len(), 260);
    assert_eq!(finish_dict["guid"].as_string().unwrap(), expected_store_guid);

    assert_eq!(profile.platform_name, "store");
    assert_eq!(profile.android_id, android_id);
    assert_eq!(profile.guid, identity.guid);
    assert_eq!(profile.storefront, "143465-2,29");
    assert_eq!(profile.store_guid, expected_store_guid);
    assert_eq!(profile.device_id, identity.device_id);
    assert_eq!(profile.local_user_hash, expected_lu(&identity.device_id));
    assert_eq!(profile.agent, expected_agent);
    assert_eq!(profile.routing_info, "");

    let reference_state = &store_fixture["state"];
    assert_eq!(
        profile.state.secondary.as_slice(),
        unhex(reference_state["secondary"].as_str().unwrap()).as_slice()
    );
    assert_eq!(
        profile.state.profile_data.as_slice(),
        unhex(reference_state["profile_data"].as_str().unwrap()).as_slice()
    );
    assert_eq!(unhex(store_fixture["request"].as_str().unwrap()).len(), 260);
    assert_ne!(profile.state.encrypted_seed, [0u8; 32]);
}

fn expected_lu(device_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(device_id.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn provision_store_honors_start_url_and_header_overrides() {
    use sha2::{Digest, Sha256};

    let fixture = fixtures();
    let session = &fixture["session"];
    let spim = unhex(session["challenge"].as_str().unwrap());
    let ptm = unhex(&fixture["session"]["store"]["ptm"].as_str().unwrap());
    let trust_key = unhex(session["trust_key"].as_str().unwrap());
    let entropy = entropy_from_fixture(session);
    let android_id = "4b83c5e60a33f2d6";
    let f2 = f2_from_android_id(android_id).unwrap();
    let identity = build_identity(android_id, &f2, "").unwrap();
    let override_lu = "a".repeat(64);

    let http = MockHttp::new(move |call| match (call.method, call.url.as_str()) {
        ("GET", STORE_BAG_URL) => json_response(json!({
            "amd-finish-provisioning": "https://auth.example/finish"
        })),
        ("POST", "https://gsd.example/start") => json_response(json!({
            "Response": {
                "Status": {"ec": 0},
                "spim": BASE64_STANDARD.encode(&spim)
            }
        })),
        ("POST", "https://auth.example/finish") => xml_response(plist_dict(vec![
            (
                "transportKey",
                plist::Value::String(BASE64_STANDARD.encode(&trust_key)),
            ),
            (
                "settingInfo",
                plist::Value::String(BASE64_STANDARD.encode(&ptm)),
            ),
        ])),
        (method, url) => panic!("unexpected {method} {url}"),
    });

    let mut start_headers = BTreeMap::new();
    start_headers.insert("X-Apple-I-MD-LU".to_owned(), override_lu.clone());
    let profile = provision_store(
        &http,
        &identity,
        1700000000.0,
        None,
        Some(entropy),
        "143465-2,29",
        Some("https://gsd.example/start"),
        Some(&start_headers),
    )
    .unwrap();

    let seen = http.take_seen();
    assert_eq!(
        seen.iter()
            .map(|call| (call.method, call.url.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("GET", STORE_BAG_URL),
            ("POST", "https://gsd.example/start"),
            ("POST", "https://auth.example/finish"),
        ]
    );
    assert_eq!(seen[1].headers["X-Apple-I-MD-LU"], override_lu);
    assert_eq!(profile.local_user_hash, override_lu);
    let hashed = Sha256::digest(identity.device_id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_ne!(hashed, override_lu);
}

fn watched_windows_spim() -> Vec<u8> {
    let fixture = fixtures();
    unhex(fixture["session"]["windows_mock"]["spim"].as_str().unwrap())
}

#[test]
fn provision_windows_device_runs_grandslam_flow_and_builds_profile() {
    let fixture = fixtures();
    let session = &fixture["session"];
    let target_key = unhex(session["windows_mock"]["target_key"].as_str().unwrap());
    let spim = watched_windows_spim();
    let entropy = entropy_from_fixture(session);

    let device_id = "11111111-2222-3333-4444-555555555555";
    let local_user_hash = "b".repeat(64);
    let hardware = [7u8; 20];
    let machine_guid = "00112233445566778899AABBCCDDEEFF00112233445566778899AABBCCDDEEFF";

    let http = MockHttp::new(move |call| match (call.method, call.url.as_str()) {
        ("GET", GSA_LOOKUP) => xml_response(plist_dict(vec![(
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
            ]),
        )])),
        ("POST", "https://gsa.example/start") => xml_response(plist_dict(vec![(
            "Response",
            plist_dict(vec![
                ("Status", status_ok()),
                ("spim", plist::Value::String(BASE64_STANDARD.encode(&spim))),
            ]),
        )])),
        ("POST", "https://gsa.example/finish") => {
            let request = read_plist_body(&call.body);
            let cpim = BASE64_STANDARD
                .decode(
                    request
                        .as_dictionary()
                        .unwrap()["Request"]
                        .as_dictionary()
                        .unwrap()["cpim"]
                        .as_string()
                        .unwrap(),
                )
                .unwrap();
            assert_eq!(cpim.len(), 276);

            let start = parse_start_parameters().unwrap();
            let end = parse_end_parameters().unwrap();
            let fields = read_challenge_fields(&spim).unwrap();
            let material = decode_spim_material(&fields.encrypted_material, &start.spim).unwrap();
            let response_key = decode_response_key(&material, &start.response_key).unwrap();
            assert_eq!(response_key.as_slice(), target_key.as_slice());

            let mut previous: [u8; 16] = cpim[4..20].try_into().unwrap();
            let mut plain = [0u8; 160];
            for offset in (0..160).step_by(16) {
                let block = &cpim[24 + offset..40 + offset];
                let decoded = aes_block_decrypt(&response_key, block).unwrap();
                for index in 0..16 {
                    plain[offset + index] = decoded[index] ^ previous[index];
                }
                previous.copy_from_slice(block);
            }

            let secondary: Vec<u8> = (0..208).map(|i| ((i * 7 + 3) & 0xff) as u8).collect();
            let mut payload = Vec::new();
            payload.extend_from_slice(&208u32.to_be_bytes());
            payload.extend_from_slice(&secondary);
            payload.extend_from_slice(&32u32.to_be_bytes());
            payload.extend_from_slice(&plain[40..72]);
            payload.extend_from_slice(&[0u8; 8]);

            let trust_key: [u8; 16] = std::array::from_fn(|i| i as u8);
            let iv: [u8; 16] = std::array::from_fn(|i| (i + 16) as u8);
            let packet_parameters = end.packet_parameters();
            let payload_key =
                derive_end_payload_key(&spim[8..248], &trust_key, &packet_parameters.payload)
                    .unwrap();
            let mut cipher = vec![0u8; payload.len()];
            let mut previous = iv;
            for offset in (0..payload.len()).step_by(16) {
                let mut block = [0u8; 16];
                for index in 0..16 {
                    block[index] = payload[offset + index] ^ previous[index];
                }
                previous = aes_block_encrypt(&payload_key, &block).unwrap();
                cipher[offset..offset + 16].copy_from_slice(&previous);
            }
            let size = cipher.len() + 55;
            let mut packet = vec![0u8; size];
            packet[0..4].copy_from_slice(&4u32.to_be_bytes());
            packet[4..20].copy_from_slice(&iv);
            packet[20..24].copy_from_slice(&(cipher.len() as u32).to_be_bytes());
            packet[24..24 + cipher.len()].copy_from_slice(&cipher);
            packet[size - 31..size - 27].copy_from_slice(&PTM_MARKER.to_be_bytes());
            let tag = compute_end_packet_tag(&packet, &end.authentication_key).unwrap();
            packet[size - 27..size - 7].copy_from_slice(&tag);

            xml_response(plist_dict(vec![(
                "Response",
                plist_dict(vec![
                    ("Status", status_ok()),
                    (
                        "ptm",
                        plist::Value::String(BASE64_STANDARD.encode(&packet)),
                    ),
                    (
                        "tk",
                        plist::Value::String(BASE64_STANDARD.encode(trust_key)),
                    ),
                    (
                        "X-Apple-I-MD-RINFO",
                        plist::Value::String("50660608".to_owned()),
                    ),
                ]),
            )]))
        }
        (method, url) => panic!("unexpected {method} {url}"),
    });

    let profile = provision_windows_device(
        &http,
        Some(device_id),
        Some(&local_user_hash),
        Some(hardware),
        Some(machine_guid),
        "143441-1,29",
        Some(1700000000.0),
        None,
        None,
        Some(entropy),
        None,
    )
    .unwrap();

    let seen = http.take_seen();
    assert_eq!(
        seen.iter()
            .map(|call| (call.method, call.url.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("GET", GSA_LOOKUP),
            ("POST", "https://gsa.example/start"),
            ("POST", "https://gsa.example/finish"),
        ]
    );
    assert_eq!(seen[0].headers["X-Mme-Device-Id"], device_id);
    assert_eq!(
        seen[0].headers["X-Apple-I-MD-LU"],
        local_user_hash.to_uppercase()
    );
    assert_eq!(
        seen[2].headers["X-Apple-I-MD-LU"],
        local_user_hash.to_uppercase()
    );


    assert_eq!(profile.platform_name, "windows");
    assert_eq!(profile.routing_info, "50660608");
    assert_eq!(profile.guid, machine_guid);
    assert_eq!(profile.device_id, device_id);
    assert_eq!(profile.local_user_hash, local_user_hash.to_uppercase());
    assert_eq!(profile.store_guid, "");
    assert_eq!(profile.android_id, "");
    assert_eq!(profile.agent, "");
    assert_eq!(profile.storefront, "143441-1,29");
    assert_eq!(
        profile.state.profile,
        reprise_auth::adi_state::PROFILE_GRANDSLAM
    );
    assert_eq!(profile.state.secondary.len(), 208);
    assert_eq!(profile.state.profile_data.len(), 60);
    let start = parse_start_parameters().unwrap();
    let tag = hardware_tag(&hardware, &start.hardware).unwrap();
    assert_eq!(&profile.state.profile_data[..20], &tag);
    assert_eq!(profile.device_key().unwrap().len(), 16);
    let otp = profile.otp_header(Some(1700000000.0)).unwrap();
    assert_eq!(BASE64_STANDARD.decode(otp).unwrap().len(), 28);
}

#[test]
fn provision_windows_device_rejects_missing_routing_info() {
    let fixture = fixtures();
    let session = &fixture["session"];
    let spim = watched_windows_spim();
    let entropy = entropy_from_fixture(session);
    let device_id = "11111111-2222-3333-4444-555555555555";
    let local_user_hash = "B".repeat(64);

    let http = MockHttp::new(move |call| match (call.method, call.url.as_str()) {
        ("POST", "https://gsa.example/start") => xml_response(plist_dict(vec![(
            "Response",
            plist_dict(vec![
                ("Status", status_ok()),
                ("spim", plist::Value::String(BASE64_STANDARD.encode(&spim))),
            ]),
        )])),
        ("POST", "https://gsa.example/finish") => xml_response(plist_dict(vec![(
            "Response",
            plist_dict(vec![
                ("Status", status_ok()),
                ("ptm", plist::Value::String(BASE64_STANDARD.encode([0u8; 311]))),
                ("tk", plist::Value::String(BASE64_STANDARD.encode([1u8; 16]))),
            ]),
        )])),
        (method, url) => panic!("unexpected {method} {url}"),
    });

    let error = provision_windows_device(
        &http,
        Some(device_id),
        Some(&local_user_hash),
        Some([7u8; 20]),
        None,
        "143441-1,29",
        Some(1700000000.0),
        Some("https://gsa.example/start"),
        Some("https://gsa.example/finish"),
        Some(entropy),
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("X-Apple-I-MD-RINFO"));
}

#[test]
fn provision_windows_device_rejects_missing_endpoints() {
    let http = MockHttp::new(|_call| json_response(json!({"urls": {}})));
    let error = provision_windows_device(
        &http,
        Some("11111111-2222-3333-4444-555555555555"),
        Some(&"B".repeat(64)),
        Some([7u8; 20]),
        None,
        "143441-1,29",
        Some(1700000000.0),
        None,
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("endpoints are missing"));
}


