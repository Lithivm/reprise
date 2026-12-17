use reprise_auth::adi_state::{StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use reprise_auth::guid::{build_guid, f1_digest20};
use reprise_auth::identity::{
    android_client_info, android_device_model, android_id_from_username, android_user_agent,
    build_identity, device_id_from_android_id, device_info, f1_from_android_id, f2_from_android_id,
    f4_from_android_id, hardware_hash_from_android_id, identity_from_username,
    normalize_android_user_agent, store_guid_from_android_id, ANDROID_DEVICE_MODELS, ZERO_SEGMENT,
};
use reprise_auth::profile::{
    hardware_hash, storefront_country, storefront_region, utc_timestamp, DeviceProfile,
};
use reprise_auth::state_import::{
    load_state_directory, parse_store_identity, profile_from,
};

const KNOWN_ANDROID_ID: &str = "4b83c5e60a33f2d6";
const KNOWN_GUID: &str = "2c3362d531abd4c8b7ad8024e64f1d0a63ca.00000000000000.00000000000000.56630dc1f5028e.00000000000000.00000000000000";

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn pattern(length: usize, seed: u32, step: u32) -> Vec<u8> {
    (0..length)
        .map(|i| ((seed + i as u32 * step) & 0xFF) as u8)
        .collect()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name),
    )
    .unwrap_or_else(|e| panic!("read {name}: {e}"))
}

#[test]
fn guid_f1_matches_kotone_vectors() {
    let cases = [
        ("4b83c5e60a33f2d6", "2c3362d531abd4c8b7ad8024e64f1d0a63caf312"),
        ("0000000000000000", "8b8b4e6a39ef24afd3bd1de82b7c0ccebfd0bc3f"),
        ("ffffffffffffffff", "d2acbf71a51822f7a3c82a5f91f1089d5ccd42aa"),
        ("0123456789abcdef", "7fbe646bcd4d162291e240cfa89313660770f860"),
        ("ABCDEF0123456789", "2605e3d8d3cd5e4175dcab62918501a01d05aa11"),
    ];
    for (aid, expected) in cases {
        assert_eq!(hex(&f1_digest20(aid).unwrap()), expected, "{aid}");
    }
    assert_eq!(
        build_guid(KNOWN_ANDROID_ID, ZERO_SEGMENT, "").unwrap(),
        KNOWN_GUID
    );
    assert!(build_guid("bad", ZERO_SEGMENT, "").is_err());
}

#[test]
fn identity_derivations_match_capture_and_validation() {
    let value = android_id_from_username("someone@example.com").unwrap();
    assert_eq!(value.len(), 16);
    assert_eq!(value, value.to_lowercase());
    assert_eq!(value, android_id_from_username("someone@example.com").unwrap());
    assert_ne!(value, android_id_from_username("beta").unwrap());
    assert!(android_id_from_username("").is_err());

    let identity = build_identity(KNOWN_ANDROID_ID, ZERO_SEGMENT, "derived").unwrap();
    assert_eq!(identity.guid, KNOWN_GUID);
    assert_eq!(identity.guid.len(), 111);
    assert_eq!(identity.f1(), KNOWN_GUID.split('.').next().unwrap());
    assert_eq!(f4_from_android_id(KNOWN_ANDROID_ID), "56630dc1f5028e");
    assert_eq!(identity.f4(), "56630dc1f5028e");
    let info = device_info(KNOWN_ANDROID_ID, "amp/5.0.2/Android/10/Pixel 8/7663314/en-US/en-US");
    assert_eq!(info.split('/').count(), 9);
    assert!(info.ends_with(&format!("/{KNOWN_ANDROID_ID}")));
    for bad in ["xyz", "ABCDEF0123456789", "4b83c5e60a33f2d"] {
        assert!(build_identity(bad, ZERO_SEGMENT, "derived").is_err(), "{bad}");
    }
    assert!(build_identity(KNOWN_ANDROID_ID, "short", "derived").is_err());
    assert!(build_identity(KNOWN_ANDROID_ID, "1234567890123.", "derived").is_err());
    assert_eq!(
        hex(&identity.hardware_hash().unwrap()),
        hex(&hardware_hash_from_android_id(KNOWN_ANDROID_ID).unwrap())
    );
    assert_eq!(identity.hardware_hash().unwrap().len(), 20);
    let dict = identity.to_dict();
    assert_eq!(dict["android_id"], KNOWN_ANDROID_ID);
    assert_eq!(dict["guid"], KNOWN_GUID);
    assert_eq!(
        dict["device_id"],
        device_id_from_android_id(KNOWN_ANDROID_ID)
    );

    let store_guid = store_guid_from_android_id(KNOWN_ANDROID_ID);
    assert_eq!(store_guid.len(), 12);
    assert_eq!(store_guid, store_guid.to_uppercase());
    assert_eq!(store_guid, store_guid_from_android_id(KNOWN_ANDROID_ID));
    assert_ne!(store_guid, store_guid_from_android_id("0000000000000000"));
    assert!(!identity.guid.contains(&store_guid));

    let ident_a1 = identity_from_username("someone@example.com", None).unwrap();
    let ident_a2 = identity_from_username("someone@example.com", None).unwrap();
    let ident_b = identity_from_username("other@example.com", None).unwrap();
    assert_eq!(ident_a1.guid, ident_a2.guid);
    let parts: Vec<&str> = ident_a1.guid.split('.').collect();
    assert_eq!(parts.len(), 6);
    assert_eq!(parts[1], f2_from_android_id(&ident_a1.android_id).unwrap());
    assert_ne!(parts[1], ZERO_SEGMENT);
    assert_ne!(parts[1], ident_b.guid.split('.').nth(1).unwrap());
    let explicit_zero = identity_from_username("someone@example.com", Some(ZERO_SEGMENT)).unwrap();
    assert_eq!(explicit_zero.guid.split('.').next().unwrap(), parts[0]);
    assert_eq!(explicit_zero.guid.split('.').nth(1).unwrap(), ZERO_SEGMENT);
    assert_eq!(
        f1_from_android_id(KNOWN_ANDROID_ID, ZERO_SEGMENT).unwrap(),
        KNOWN_GUID.split('.').next().unwrap()
    );
}

#[test]
fn android_device_model_and_user_agent_behaviour() {
    for (_, _, _, dt) in ANDROID_DEVICE_MODELS {
        assert_eq!(dt, "66");
    }
    assert!(android_user_agent(KNOWN_ANDROID_ID).ends_with("(dt:66)"));
    assert_eq!(
        normalize_android_user_agent(
            "Music/6.0 Android/13 model/Pixel 7 build/TQ3A.230805.001 (dt:65)"
        ),
        "Music/6.0 Android/13 model/Pixel 7 build/TQ3A.230805.001 (dt:66)"
    );
    assert_eq!(
        normalize_android_user_agent(
            "Music/6.0 Android/14 model/SM-S918B build/UP1A.231005.007 (dt:67) "
        ),
        "Music/6.0 Android/14 model/SM-S918B build/UP1A.231005.007 (dt:66)"
    );
    assert_eq!(
        normalize_android_user_agent("CustomAgent/1.0 (dt:65)"),
        "CustomAgent/1.0 (dt:65)"
    );
    assert_eq!(
        normalize_android_user_agent("Music/6.0 Android/13 model/X build/Y (dt:66)"),
        "Music/6.0 Android/13 model/X build/Y (dt:66)"
    );
    let (model, os_ver, build, _dt) = android_device_model(KNOWN_ANDROID_ID);
    assert_eq!(
        android_client_info(KNOWN_ANDROID_ID),
        format!(
            "<{model}> <Android;{os_ver};{build}> <com.apple.AuthKit/1 (com.apple.android.music/6.0)>"
        )
    );
    let state = StateBody {
        profile: PROFILE_STORE,
        profile_data: vec![0u8; 60],
        secondary: vec![0u8; 272],
        encrypted_seed: vec![0u8; 32],
        extra_data: vec![0u8; 8],
        option: None,
    };
    for platform_name in ["store", "android", ""] {
        let profile = DeviceProfile {
            agent: "Music/6.0 Android/13 model/CPH2451 build/TP1A.220905.001 (dt:64)".to_owned(),
            platform_name: platform_name.to_owned(),
            ..DeviceProfile::new(KNOWN_ANDROID_ID, KNOWN_GUID, state.clone())
        };
        assert_eq!(
            profile.user_agent(),
            "Music/6.0 Android/13 model/CPH2451 build/TP1A.220905.001 (dt:66)"
        );
    }
}

#[test]
fn profile_store_headers_and_store_ids() {
    let state = StateBody {
        profile: PROFILE_STORE,
        profile_data: (0..60u8).collect(),
        secondary: (0..272u32).map(|i| ((i * 11 + 3) & 0xFF) as u8).collect(),
        encrypted_seed: (0..32u8).collect(),
        extra_data: vec![0u8; 8],
        option: None,
    };
    let profile = DeviceProfile::new(KNOWN_ANDROID_ID, KNOWN_GUID, state.clone());
    assert_eq!(profile.machine_id_header().len(), 80);
    let first = profile.otp_header(Some(1700000000.0)).unwrap();
    let second = profile.otp_header(Some(1700000030.0)).unwrap();
    assert_eq!(first.len(), 32);
    assert_ne!(first, second);
    assert_eq!(first, profile.otp_header(Some(1700000000.0)).unwrap());
    let restored = DeviceProfile::from_dict(&profile.to_dict()).unwrap();
    assert_eq!(restored.android_id, profile.android_id);
    assert_eq!(restored.state.secondary, state.secondary);
    assert_eq!(
        restored.otp_header(Some(1700000000.0)).unwrap(),
        first
    );

    assert_eq!(hardware_hash(KNOWN_ANDROID_ID).len(), 20);
    assert_eq!(
        hardware_hash(KNOWN_ANDROID_ID),
        hardware_hash(KNOWN_ANDROID_ID)
    );
    assert_ne!(
        hardware_hash(KNOWN_ANDROID_ID),
        hardware_hash("0000000000000000")
    );

    let with_guid = DeviceProfile {
        store_guid: "abcdef123456".to_owned(),
        ..DeviceProfile::new("0".repeat(16), "x".repeat(111), state.clone())
    };
    assert_eq!(with_guid.store_id().unwrap(), "ABCDEF123456");
    let guid_direct = DeviceProfile::new("", "ABCDEF123456", state.clone());
    assert_eq!(guid_direct.store_id().unwrap(), "ABCDEF123456");
    let from_aid = DeviceProfile::new(KNOWN_ANDROID_ID, "x".repeat(111), state.clone());
    assert_eq!(
        from_aid.store_id().unwrap(),
        store_guid_from_android_id(KNOWN_ANDROID_ID)
    );
    let missing = DeviceProfile::new("", "x".repeat(111), state.clone());
    assert!(missing.store_id().is_err());
    assert_eq!(
        from_aid.store_device_id().unwrap(),
        device_id_from_android_id(KNOWN_ANDROID_ID)
    );
    assert!(missing.store_device_id().is_err());
}

#[test]
fn profile_grandslam_android_windows_and_mac_otp_shapes() {
    let gsa = DeviceProfile::new(
        "0".repeat(16),
        "x",
        StateBody {
            profile: PROFILE_GRANDSLAM,
            profile_data: vec![0u8; 60],
            secondary: vec![0u8; 384],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    assert_eq!(gsa.device_key().unwrap().len(), 16);
    let header = gsa.otp_header(Some(1700000000.0)).unwrap();
    let decoded = decode_b64(&header);
    assert_eq!(decoded.len(), 28);
    assert_eq!(&decoded[..4], &[0, 0, 0, 5]);

    let windows = DeviceProfile::new(
        "0".repeat(16),
        "x",
        StateBody {
            profile: PROFILE_GRANDSLAM,
            profile_data: vec![0u8; 60],
            secondary: vec![0u8; 208],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    assert_eq!(windows.device_key().unwrap().len(), 16);
    let decoded = decode_b64(&windows.otp_header(Some(1700000000.0)).unwrap());
    assert_eq!(decoded.len(), 28);
    assert_eq!(&decoded[..4], &[0, 0, 0, 5]);
    assert_eq!(&decoded[24..28], &[0, 0, 0, 2]);

    let unsupported = DeviceProfile::new(
        "0".repeat(16),
        "x",
        StateBody {
            profile: PROFILE_GRANDSLAM,
            profile_data: vec![0u8; 60],
            secondary: vec![0u8; 224],
            encrypted_seed: vec![0u8; 32],
            extra_data: vec![0u8; 8],
            option: None,
        },
    );
    assert!(unsupported.device_key().is_err());

    let mut with_headers = DeviceProfile {
        routing_info: "12345".to_owned(),
        device_id: "11111111-2222-3333-4444-555555555555".to_owned(),
        local_user_hash: "lu".to_owned(),
        ..gsa.clone()
    };
    with_headers.platform_name = "android".to_owned();
    let headers = with_headers.anisette_headers(Some(1700000000.0)).unwrap();
    assert_eq!(
        headers.get("X-Apple-I-Client-Time").map(String::as_str),
        Some("2023-11-14T22:13:20Z")
    );
    assert_eq!(headers.get("X-Apple-I-TimeZone").map(String::as_str), Some("UTC"));
    assert_eq!(headers.get("X-Apple-I-MD-RINFO").map(String::as_str), Some("12345"));
    assert_eq!(headers.get("X-Mme-Device-Id").map(String::as_str), Some("11111111-2222-3333-4444-555555555555"));
    assert_eq!(headers.get("X-Apple-I-MD-LU").map(String::as_str), Some("lu"));
    assert_eq!(headers.len(), 11);
    let mut store_state = gsa.state.clone();
    store_state.profile = PROFILE_STORE;
    let store_profile = DeviceProfile::new("0".repeat(16), "x", store_state);
    assert!(store_profile.anisette_headers(None).is_err());

    assert_eq!(utc_timestamp(0.0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_timestamp(1700000000.0), "2023-11-14T22:13:20Z");
    assert_eq!(utc_timestamp(951782400.0), "2000-02-29T00:00:00Z");

    assert_eq!(storefront_country(Some("143465-2,29"), "us"), "cn");
    assert_eq!(storefront_country(Some("JP"), "us"), "jp");
    assert_eq!(storefront_country(Some(""), "us"), "us");
    assert_eq!(storefront_country(None, "gb"), "gb");
    assert_eq!(storefront_region(Some("143465-2,29"), "us"), ("zh_CN", "Asia/Shanghai"));
    assert_eq!(storefront_region(Some("unknown"), "us"), ("en_US", "America/New_York"));
}

fn decode_b64(text: &str) -> Vec<u8> {
    use base64::prelude::{Engine as _, BASE64_STANDARD};
    BASE64_STANDARD.decode(text).unwrap()
}

#[test]
fn profile_store_otp_matches_reference_vector() {
    let hw_hash = pattern(20, 0x61, 7);
    let file_prefix = pattern(32, 0x81, 0x0B);
    let digest = reprise_auth::file_key::derive_file_key_digest(&hw_hash, &file_prefix, None).unwrap();
    let body_bytes = reprise_auth::state_file::decode_bound_state_file(&digest, &fixture("ref_store_adi.pb")).unwrap();
    let state = reprise_auth::state_file::parse_state_body(&body_bytes).unwrap();
    let profile = DeviceProfile::new("", "AABBCCDDEEFF", state);
    assert_eq!(
        profile.machine_id_header(),
        "xSAJJadUzk9+/S7R0g0a8KAg2djQ1drf5Onu8/j9AgcMERYbICUqLzQ5PkNITVJXXGFma3B1en+EiY6T"
    );
    assert_eq!(
        hex(&profile.device_key().unwrap()),
        "a1d9fe8fa1e80a73cc8a4069f30d0d15"
    );
    assert_eq!(
        profile.otp_header(Some(58123456.0 * 30.0)).unwrap(),
        "AAAABAAAABDmt8jpSabAenwxGyG/rTLE"
    );
}

#[test]
fn windows_adi_matches_hiro_vectors() {
    use reprise_auth::adi_windows::{
        decode_windows_device_key, generate_windows_otp, windows_gsa_hash, windows_machine_guid,
    };
    let seed = pattern(32, 0x10, 3);
    let key = pattern(16, 0xA0, 5);
    let sec = pattern(208, 0x45, 0x13);
    assert_eq!(
        hex(&windows_gsa_hash(b"")),
        "18bd8a5c0e1cf6142746a2166ca7ac8298fcb5fe7e6417c8fbd4931b37ecfd0d"
    );
    assert_eq!(
        hex(&windows_gsa_hash(&(0..80u8).collect::<Vec<_>>())),
        "8a24458335a1d1f2a4b3efd0cb3de67e43225e7c3f37fb5724897d5a718af50c"
    );
    assert_eq!(
        hex(&decode_windows_device_key(&sec).unwrap()),
        "529edfe5d83fd67dcf9879cd09704fe8"
    );
    assert_eq!(
        hex(&generate_windows_otp(&seed, 58123456, &key).unwrap()),
        "6658a70bb43b0271cc1b5908108a3d74"
    );
    assert_eq!(
        windows_machine_guid(Some(b"seed")),
        "19B25856.E1C150CA.834CFFC8.B59B23AD.BD0EC038.9E58EB22.B3B64768"
    );
}

#[test]
fn state_import_parses_identity_and_loads_reference_directory() {
    let hw_hash = pattern(20, 0x61, 7);
    let doc = serde_json::json!({
        "version": 3,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": hex(&hw_hash),
    });
    let identity = parse_store_identity(&doc).unwrap();
    assert_eq!(identity.version, 3);
    assert_eq!(identity.guid.len(), 12);
    assert_eq!(identity.guid, identity.guid.to_uppercase());
    assert_eq!(identity.platform, "");
    assert_eq!(identity.local_user_hash, "");
    assert_eq!(identity.routing_info, "");

    let with_guid = serde_json::json!({
        "version": 4,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": hex(&hw_hash),
        "guid": "abcdef123456",
        "platform": "android",
        "local_user_hash": "lu-hash",
        "routing_info": "12345654321",
    });
    let parsed = parse_store_identity(&with_guid).unwrap();
    assert_eq!(parsed.guid, "ABCDEF123456");
    assert_eq!(parsed.platform, "android");
    assert_eq!(parsed.local_user_hash, "lu-hash");
    assert_eq!(parsed.routing_info, "12345654321");

    assert!(parse_store_identity(&serde_json::json!({"version": 2, "device_id": "11111111-2222-3333-4444-555555555555", "hardware_hash": hex(&hw_hash)})).is_err());
    assert!(parse_store_identity(&serde_json::json!({"version": 3, "device_id": "short", "hardware_hash": hex(&hw_hash)})).is_err());
    assert!(parse_store_identity(&serde_json::json!({"version": 3, "device_id": "11111111-2222-3333-4444-555555555555", "hardware_hash": "00"})).is_err());
    assert!(parse_store_identity(&serde_json::json!({"version": 3, "device_id": "11111111-2222-3333-4444-555555555555", "hardware_hash": hex(&hw_hash), "guid": "short"})).is_err());
    assert!(parse_store_identity(&serde_json::json!([1, 2, 3])).is_err());

    let dir = std::env::temp_dir().join(format!(
        "reprise-auth-state-import-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let identity_doc = serde_json::json!({
        "version": 3,
        "device_id": "11111111-2222-3333-4444-555555555555",
        "hardware_hash": hex(&hw_hash),
        "guid": "abcdef123456",
        "platform": "android",
        "local_user_hash": "lu-hash",
        "routing_info": "12345654321",
    });
    std::fs::write(dir.join("identity.json"), serde_json::to_vec(&identity_doc).unwrap()).unwrap();
    std::fs::write(dir.join("adi.pb"), fixture("ref_store_adi.pb")).unwrap();
    let (identity, state) = load_state_directory(&dir, "adi.pb", true).unwrap();
    assert_eq!(identity.guid, "ABCDEF123456");
    assert_eq!(state.profile, PROFILE_STORE);
    assert_eq!(state.secondary, fixture("store_sec_raw.bin"));
    let profile = profile_from(&identity, state, "143441-1,29");
    assert_eq!(profile.guid, "ABCDEF123456");
    assert_eq!(profile.store_guid, "ABCDEF123456");
    assert_eq!(profile.platform_name, "android");
    assert_eq!(profile.device_id, "11111111-2222-3333-4444-555555555555");
    assert!(load_state_directory(&dir, "missing.pb", false).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
