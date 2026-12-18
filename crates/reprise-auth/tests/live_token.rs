use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reprise_auth::live::{
    acquire_amp_tokens, build_signed_actions_payload, decode_amp_reply, exchange_api_token,
    exchange_media_user_token, fetch_fps_certificate, fetch_media_playlist_with_info,
    is_api_token_fresh, media_token, parse_jwt_exp, parse_media_playlist_duration_ms,
    request_master_playlist, select_variant, AMP_TOKEN_URL, BUNDLE_ID, BUNDLE_VERSION, CLIENT_ID,
    FPS_CERT_URL, SF_API_TOKEN_BASE_URL,
};
use reprise_auth::store::{StoreClient, StoreSession, StoreSigner};
use reprise_crypto::Result as CryptoResult;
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

fn response(status: u16, body: Vec<u8>) -> HttpResponse {
    HttpResponse {
        status,
        body,
        headers: Vec::new(),
    }
}

fn json_response(value: Value) -> HttpResponse {
    response(200, serde_json::to_vec(&value).unwrap())
}

fn make_jwt(payload: Value) -> String {
    let header = BASE64_STANDARD.encode(br#"{"alg":"ES256","kid":"TESTKID"}"#).replace('=', "");
    let body = BASE64_STANDARD
        .encode(serde_json::to_vec(&payload).unwrap())
        .replace('+', "-")
        .replace('/', "_")
        .replace('=', "");
    format!("{header}.{body}.c2ln")
}

struct StubSap {
    signed: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl StoreSigner for StubSap {
    fn sign(&self, body: &[u8]) -> CryptoResult<Vec<u8>> {
        self.signed.lock().unwrap().push(body.to_vec());
        let mut out = b"SAPSIG:".to_vec();
        out.extend_from_slice(body);
        Ok(out)
    }
}

fn make_session() -> StoreSession {
    StoreSession {
        guid: "a".repeat(36)
            + ".00000000000000.00000000000000.11111111111111.00000000000000.00000000000000",
        user_agent: BUNDLE_VERSION.to_owned(),
        machine_id: "AMDM_VAL".to_owned(),
        storefront: "143462-1,31".to_owned(),
        cookies: Default::default(),
        account: json!({"dsPersonId": "10002000300", "passwordToken": "PT_SECRET"}),
    }
}

fn token_bag() -> Value {
    json!({
        "sf-api-token-service-url": SF_API_TOKEN_BASE_URL,
        "createMusicToken": AMP_TOKEN_URL,
        "signed-actions": {
            "apiToken": {
                "apiToken": {
                    "headers": ["x-apple-store-front", "x-apple-amd-m", "x-dsid"],
                    "fields": ["clientId"]
                }
            }
        }
    })
}

#[test]
fn signed_actions_payload_uses_bag_spec_or_defaults() {
    let bag = token_bag();
    let url = format!("{SF_API_TOKEN_BASE_URL}?clientId={CLIENT_ID}&version=1");
    let mut headers = BTreeMap::new();
    headers.insert("X-Apple-Store-Front".to_owned(), " 143462-1,31 ".to_owned());
    headers.insert("X-Apple-AMD-M".to_owned(), "AMDM_TOKEN_DATA".to_owned());
    headers.insert("X-Dsid".to_owned(), "12345678901".to_owned());
    headers.insert("Accept".to_owned(), "*/*".to_owned());
    assert_eq!(
        build_signed_actions_payload(Some(&bag), &url, &headers, "apiToken"),
        "143462-1,31AMDM_TOKEN_DATA12345678901musicAndroid".as_bytes()
    );

    let defaults = json!({});
    let mut headers = BTreeMap::new();
    headers.insert("X-Apple-Store-Front".to_owned(), "143441-1,29".to_owned());
    headers.insert("X-Apple-AMD-M".to_owned(), "MID80".to_owned());
    headers.insert("X-Dsid".to_owned(), "999".to_owned());
    assert_eq!(
        build_signed_actions_payload(Some(&defaults), &url, &headers, "apiToken"),
        "143441-1,29MID80999musicAndroid".as_bytes()
    );
}

#[test]
fn jwt_exp_and_freshness() {
    let token = make_jwt(json!({"iss": "UDK28SN10P", "iat": 1700000000u64, "exp": 1702592000u64}));
    assert_eq!(parse_jwt_exp(Some(&token)), Some(1702592000.0));
    assert!(is_api_token_fresh(Some(&token), None, Some(1700000100.0), 300.0));
    assert!(!is_api_token_fresh(Some(&token), None, Some(1702591900.0), 300.0));
    assert_eq!(parse_jwt_exp(Some("not-a-jwt")), None);
    assert!(!is_api_token_fresh(Some(""), None, Some(1700000000.0), 300.0));
}

#[test]
fn amp_reply_decoding_and_media_token_extraction() {
    let parsed = decode_amp_reply(br#"{"token":"abc"}"#).unwrap();
    assert_eq!(media_token(&parsed).unwrap(), "abc");
    let suffixed = decode_amp_reply(br#"{"apple_token":"xyz"}"#).unwrap();
    assert_eq!(media_token(&suffixed).unwrap(), "xyz");
    let refusal = decode_amp_reply(br#"{"customerMessage":"AMD-Action:createAmpToken:SM"}"#).unwrap();
    let error = media_token(&refusal).unwrap_err().to_string();
    assert!(error.contains("AMD-Action:createAmpToken:SM"));

    let plist_error = decode_amp_reply(
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
          <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\
          <plist version=\"1.0\"><dict><key>customerMessage</key><string>refused</string></dict></plist>",
    )
    .unwrap();
    assert_eq!(plist_error.get("customerMessage").and_then(Value::as_str), Some("refused"));
    assert!(decode_amp_reply(b"not-a-document").is_err());
}

#[test]
fn full_token_chain_signs_api_token_and_skips_signature_for_amp_token() {
    let api_jwt = make_jwt(json!({"iss": "UDK28SN10P", "exp": 1702592000u64}));
    let signed = Arc::new(Mutex::new(Vec::new()));
    let client_jwt = api_jwt.clone();
    let http = MockHttp::new(move |req| {
        if req.url.contains("/apiToken") {
            json_response(json!({"token": client_jwt, "clientId": CLIENT_ID}))
        } else if req.url == AMP_TOKEN_URL {
            json_response(json!({"music_token": "MUT_LIVE_244"}))
        } else {
            response(404, Vec::new())
        }
    });
    let mut client = StoreClient::new(http)
        .with_guid("STOREGUID123")
        .with_machine_id_header("AMDM_VAL")
        .with_otp_header(|| "AMD_OTP".to_owned())
        .with_signer(Box::new(StubSap {
            signed: signed.clone(),
        }));
    client.bag = Some(token_bag());
    let mut session = make_session();
    let tokens = acquire_amp_tokens(
        &mut client,
        &mut session,
        Some(1_700_000_000.0),
        CLIENT_ID,
        1,
        BUNDLE_ID,
        BUNDLE_VERSION,
    )
    .unwrap();
    assert_eq!(tokens.api_token, api_jwt);
    assert_eq!(tokens.media_user_token, "MUT_LIVE_244");
    assert_eq!(tokens.api_token_expires_at, Some(1702592000.0));
    assert_eq!(
        signed.lock().unwrap()[0],
        "143462-1,31AMDM_VAL10002000300musicAndroid".as_bytes()
    );

    let seen = client.http.seen();
    let api_call = seen.iter().find(|item| item.url.contains("/apiToken")).unwrap();
    assert_eq!(api_call.method, "GET");
    assert!(!api_call.headers.contains_key("Content-Type"));
    assert!(api_call.headers.contains_key("X-Apple-ActionSignature"));
    let amp_call = seen.iter().find(|item| item.url == AMP_TOKEN_URL).unwrap();
    assert_eq!(amp_call.method, "POST");
    assert!(!amp_call.headers.contains_key("X-Apple-ActionSignature"));
    assert_eq!(
        amp_call.headers.get("X-Apple-Requesting-Bundle-Id").map(String::as_str),
        Some(BUNDLE_ID)
    );
    assert_eq!(
        amp_call.headers.get("X-Apple-Requesting-Bundle-Version").map(String::as_str),
        Some(BUNDLE_VERSION)
    );
    let body: Value = serde_json::from_slice(&amp_call.body).unwrap();
    assert_eq!(body["assertion"], api_jwt);
    assert_eq!(body["guid"], session.guid);
    assert_eq!(body["tcc-acceptance-date"], "1700000000000");
}

#[test]
fn token_exchange_errors_surface_status_and_refusal() {
    let http = MockHttp::new(|_| response(401, br#"{"status":"verificationFailure"}"#.to_vec()));
    let mut client = StoreClient::new(http).with_guid("G").with_otp_header(|| "O".to_owned());
    client.bag = Some(json!({"sf-api-token-service-url": SF_API_TOKEN_BASE_URL}));
    let mut session = make_session();
    let error = exchange_api_token(&mut client, &mut session, CLIENT_ID, 1, None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("401"));

    let http = MockHttp::new(|_| {
        response(
            200,
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
              <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\
              <plist version=\"1.0\"><dict><key>customerMessage</key><string>AMD-Action:createAmpToken:SM</string><key>failureType</key><string>5002</string></dict></plist>"
                .to_vec(),
        )
    });
    let mut client = StoreClient::new(http).with_guid("G").with_otp_header(|| "O".to_owned());
    client.bag = Some(json!({"createMusicToken": AMP_TOKEN_URL}));
    let error = exchange_media_user_token(
        &mut client,
        &mut session,
        "jwt",
        1_700_000_000.0,
        BUNDLE_ID,
        BUNDLE_VERSION,
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("AMD-Action:createAmpToken:SM"));
}

#[test]
fn master_playlist_request_and_variant_selection() {
    let http = MockHttp::new(|req| match req.url.as_str() {
        "https://play.music.apple.com/WebObjects/MZPlay.woa/wa/webPlayback" => json_response(json!({
            "data": [{"attributes": {"hls": "https://cdn.example/master.m3u8"}}]
        })),
        "https://cdn.example/master.m3u8" => response(
            200,
            b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=9000000,CODECS=\"alac\",AUDIO=\"audio-alac-stereo-192000-24\"\nhires.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\",AUDIO=\"audio-stereo-256\"\naac.m3u8\n".to_vec(),
        ),
        _ => response(404, Vec::new()),
    });
    let master_url = request_master_playlist(&http, "dev", "mut", "1234", "agent").unwrap();
    assert_eq!(master_url, "https://cdn.example/master.m3u8");
    let (variant, variant_url) = select_variant(&http, &master_url, "alac", None, 192000).unwrap();
    assert_eq!(variant.uri, "hires.m3u8");
    assert_eq!(variant_url, "https://cdn.example/hires.m3u8");

    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_owned(), "Bearer dev".to_owned());
    let seen = http.seen();
    assert_eq!(seen[0].method, "POST");
    let body: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(body["salableAdamId"], "1234");

    let fallback = MockHttp::new(|_| {
        json_response(json!({
            "data": [{"attributes": {"assets": [{"flavor": "28:ctrp256", "URL": "https://cdn.example/legacy.m3u8"}]}}]
        }))
    });
    assert_eq!(
        request_master_playlist(&fallback, "dev", "mut", "1234", "agent").unwrap(),
        "https://cdn.example/legacy.m3u8"
    );
    let empty = MockHttp::new(|_| json_response(json!({"data": []})));
    assert!(request_master_playlist(&empty, "dev", "mut", "1234", "agent").is_err());
}

#[test]
fn media_playlist_duration_and_range_info() {
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:9.5,\nseg1.m4s\n#EXTINF:4.25,\nseg2.m4s\n";
    assert_eq!(parse_media_playlist_duration_ms(text), Some(13_750));
    assert_eq!(parse_media_playlist_duration_ms("#EXTM3U\n"), None);
    assert_eq!(
        parse_media_playlist_duration_ms("#EXTINF:1.5,\n#EXTINF:2.5,\n"),
        Some(4_000)
    );

    let ranged = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://k/1\"\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"100@0\"\n#EXTINF:15.0,\n#EXT-X-BYTERANGE:50@100\nseg1.m4s\n#EXTINF:15.0,\n#EXT-X-BYTERANGE:60@150\nseg2.m4s\n";
    let http = MockHttp::new(move |_| response(200, ranged.as_bytes().to_vec()));
    let (media, info) = fetch_media_playlist_with_info(&http, "https://cdn.example/media.m3u8", None).unwrap();
    assert_eq!(media.parts.len(), 2);
    assert_eq!(info.playlist_duration_ms, Some(30_000));
    assert_eq!(info.expected_ranged_bytes, Some(210));
    assert_eq!(info.segment_count, 2);
}

#[test]
fn fps_certificate_fetch_errors() {
    let http = MockHttp::new(|req| {
        assert_eq!(req.url, FPS_CERT_URL);
        response(200, b"CERTDER".to_vec())
    });
    assert_eq!(fetch_fps_certificate(&http, None).unwrap(), b"CERTDER");

    let empty = MockHttp::new(|_| response(200, Vec::new()));
    assert!(fetch_fps_certificate(&empty, None).is_err());
    let missing = MockHttp::new(|_| response(404, Vec::new()));
    let error = fetch_fps_certificate(&missing, None).unwrap_err().to_string();
    assert!(error.contains("404"));
}
