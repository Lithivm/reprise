use std::collections::BTreeMap;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use reprise_auth::sap::{make_profile_certificate, make_profile_info, make_session_blob, SapEntropy, SapSession};
use reprise_auth::sap_certificate::certificate_parameters;
use reprise_auth::sap_core::{
    decode_key_material, decode_key_material_blocks, decode_key_stream_byte, initial_state,
    parse_key_material_fields, KeyMaterialParameters,
};
use reprise_auth::sap_driver::{open_sap_session, sap_content_type};
use reprise_auth::sap_initial::{
    assemble_initial_request, encode_initial_oaep, encrypt_initial_payload, mgf1_sha1, rsa_public,
};
use reprise_auth::sap_session::{
    mac_control_program, mac_parameters, prepare_mac_pair_sums, recover_mac_key_from_second_words,
    DECODER_CONSTANTS,
};
use reprise_auth::sap_signing::{
    assemble_signature, authenticator_message, request_authenticator, request_digest, sign_request,
};

fn pattern(length: usize, seed: u32, step: u32) -> Vec<u8> {
    (0..length)
        .map(|i| ((seed + i as u32 * step) & 0xFF) as u8)
        .collect()
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name),
    )
    .unwrap_or_else(|e| panic!("read {name}: {e}"))
}

fn fixture_json() -> serde_json::Value {
    serde_json::from_slice(&fixture_bytes("sap_vectors.json")).unwrap()
}

fn fixed_entropy() -> SapEntropy {
    SapEntropy {
        initial: pattern(104, 0x11, 7),
        profile: pattern(33, 0x22, 5),
        certificate: (1..=16u8).collect(),
    }
}

#[test]
fn sap_certificate_and_session_request_match_vectors() {
    let vectors = fixture_json();
    let container = fixture_bytes("sap_cert_container.bin");
    let params = certificate_parameters(&container).unwrap();
    assert_eq!(hex(&params.modulus), vectors["cert_modulus"].as_str().unwrap());
    assert_eq!(
        hex(&params.identifier),
        vectors["cert_identifier"].as_str().unwrap()
    );
    assert_eq!(
        from_hex(vectors["cert_identifier"].as_str().unwrap()),
        0x1122334455667788u64.to_be_bytes()
    );
    assert!(certificate_parameters(&container[..4]).is_err());
    let mut bad = container.clone();
    bad[1] = 0;
    assert!(certificate_parameters(&bad).is_err());
    bad[1] = 10;
    assert!(certificate_parameters(&bad).is_err());
    let mut bad_der = container.clone();
    let der_start = 6;
    bad_der[der_start] = 0x31;
    assert!(certificate_parameters(&bad_der).is_err());

    let entropy = fixed_entropy();
    let session = SapSession::new(&container, Some(&entropy), 66).unwrap();
    assert_eq!(
        hex(&session.request),
        vectors["session_request"].as_str().unwrap()
    );
    assert_eq!(session.request.len(), 354);
    assert_eq!((session.request[0], session.request[1]), (1, 8));
    assert!(!session.ready());
    assert!(session.sign(b"x", None).is_err());
    assert_eq!(
        hex(&make_profile_info(&entropy.profile).unwrap()),
        vectors["profile_info"].as_str().unwrap()
    );
    assert_eq!(
        hex(&make_profile_certificate()),
        vectors["profile_certificate"].as_str().unwrap()
    );
    let profile_key = pattern(16, 0x31, 3);
    let ticket = pattern(159, 0x41, 5);
    let blob = make_session_blob(
        &make_profile_certificate(),
        &make_profile_info(&entropy.profile).unwrap(),
        &profile_key,
        &ticket,
        66,
    )
    .unwrap();
    assert_eq!(hex(&blob), vectors["session_blob"].as_str().unwrap());
    assert!(make_session_blob(&[0u8; 255], &[0u8; 16], &profile_key, &ticket, 66).is_err());
    assert!(make_profile_info(&[0u8; 32]).is_err());

    let generated = SapEntropy::random();
    assert_eq!(generated.initial.len(), 104);
    assert_eq!(generated.profile.len(), 33);
    assert!(generated.certificate.iter().all(|b| *b != 0));
}

#[test]
fn sap_initial_primitives_match_vectors() {
    let vectors = fixture_json();
    let container = fixture_bytes("sap_cert_container.bin");
    let params = certificate_parameters(&container).unwrap();
    let key = pattern(20, 0x51, 3);
    let iv = pattern(16, 0x61, 3);
    let loader_key = pattern(16, 0x71, 3);
    let payload_nonce = pattern(16, 0x81, 3);
    let transport_key = pattern(16, 0x91, 3);
    let auth_key = pattern(20, 0xA1, 3);
    let rsa_block = [vec![0u8], pattern(255, 0xC1, 5)].concat();

    let encrypted = encrypt_initial_payload(
        &loader_key,
        &payload_nonce,
        &reprise_auth::sap::PAYLOAD_PADDING,
        &transport_key,
        &iv,
        66,
    )
    .unwrap();
    assert_eq!(hex(&encrypted), vectors["encrypt_initial_payload"].as_str().unwrap());
    assert_eq!(hex(&mgf1_sha1(b"sap-mgf-seed", 100)), vectors["mgf1"].as_str().unwrap());

    let oaep_message = pattern(33, 0x23, 7);
    let oaep_seed = pattern(20, 0x33, 11);
    assert_eq!(
        hex(&encode_initial_oaep(&oaep_message, &oaep_seed).unwrap()),
        vectors["encode_oaep"].as_str().unwrap()
    );
    assert_eq!(
        hex(&assemble_initial_request(&params.identifier, &rsa_block, &iv, &encrypted, &auth_key).unwrap()),
        vectors["assemble_initial_request"].as_str().unwrap()
    );
    assert_eq!(
        hex(&rsa_public(&rsa_block, &params.modulus, 65537).unwrap()),
        vectors["rsa_public"].as_str().unwrap()
    );
    assert!(encode_initial_oaep(&vec![0u8; 215], &oaep_seed).is_err());
    assert!(encrypt_initial_payload(&key, &payload_nonce, &[0u8; 11], &transport_key, &iv, 1).is_err());
}

#[test]
fn sap_signing_matches_vectors() {
    let vectors = fixture_json();
    let blob = from_hex(vectors["session_blob"].as_str().unwrap());
    let nonce = pattern(16, 0xB1, 7);
    let body = b"sap request body\x00\x01\x02";
    let signing_key = pattern(16, 0xD1, 3);
    assert_eq!(
        hex(&request_digest(&blob, body).unwrap()),
        vectors["request_digest"].as_str().unwrap()
    );
    assert_eq!(
        hex(&authenticator_message(&blob, body).unwrap()),
        vectors["authenticator_message"].as_str().unwrap()
    );
    let authenticator = request_authenticator(&signing_key, &nonce, &blob, body).unwrap();
    assert_eq!(
        hex(&authenticator),
        vectors["request_authenticator"].as_str().unwrap()
    );
    assert_eq!(
        hex(&assemble_signature(&nonce, &authenticator, &blob).unwrap()),
        vectors["assemble_signature"].as_str().unwrap()
    );
    assert_eq!(
        hex(&sign_request(&signing_key, &nonce, &blob, body).unwrap()),
        vectors["sign_request"].as_str().unwrap()
    );
    assert!(request_digest(&[0u8; 447], body).is_err());
    assert!(request_digest(&blob, &vec![0u8; 1048577]).is_err());
    assert!(sign_request(&signing_key, &[0u8; 15], &blob, body).is_err());
}

#[test]
fn sap_core_and_session_vectors_match() {
    let vectors = fixture_json();
    let stream_input = pattern(16, 0xE1, 9);
    let mut state = initial_state();
    let mut outputs = Vec::new();
    for byte in stream_input {
        let (out, next) = decode_key_stream_byte(state, byte as u32);
        outputs.push(out);
        state = next;
    }
    assert_eq!(
        hex(&outputs),
        vectors["key_stream_output"].as_str().unwrap()
    );
    let expected_state = vectors["key_stream_final_state"].as_array().unwrap();
    assert_eq!(state.first, expected_state[0].as_u64().unwrap() as u32);
    assert_eq!(state.second, expected_state[1].as_u64().unwrap() as u32);
    assert_eq!(state.third, expected_state[2].as_u64().unwrap() as u32);
    assert_eq!(state.fourth, expected_state[3].as_u64().unwrap() as u32);

    let material_input = pattern(1248, 0x0F, 13);
    let loader = KeyMaterialParameters {
        key: pattern(16, 0x1F, 3).try_into().unwrap(),
        iv: pattern(16, 0x2F, 5).try_into().unwrap(),
        input_mask: pattern(16, 0x3F, 7).try_into().unwrap(),
        output_mask: pattern(16, 0x4F, 9).try_into().unwrap(),
    };
    assert_eq!(
        hex(&decode_key_material(&material_input, &loader).unwrap()),
        vectors["decode_key_material"].as_str().unwrap()
    );
    assert_eq!(
        hex(&decode_key_material_blocks(&material_input, &loader).unwrap()),
        vectors["decode_key_material_blocks"].as_str().unwrap()
    );
    assert!(decode_key_material(&material_input[..1247], &loader).is_err());

    let mut crafted = Vec::new();
    let mut append_field = |value: &[u8]| {
        crafted.extend_from_slice(&(value.len() as u32).to_be_bytes());
        crafted.extend_from_slice(value);
    };
    let small = [
        pattern(16, 0x10, 3),
        pattern(16, 0x20, 5),
        pattern(16, 0x30, 7),
    ];
    let large = [pattern(576, 0x40, 9), pattern(576, 0x50, 11)];
    let final_field = pattern(16, 0x60, 13);
    for field in &small {
        append_field(field);
    }
    for field in &large {
        append_field(field);
    }
    append_field(&final_field);
    crafted.extend_from_slice(&[0u8; 8]);
    assert_eq!(crafted.len(), 1248);
    let position_mask = pattern(16, 0xA0, 3);
    let masked: Vec<u8> = crafted
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ position_mask[i % 16])
        .collect();
    let parsed = parse_key_material_fields(&masked, &position_mask).unwrap();
    assert_eq!(parsed.small_fields[0].to_vec(), small[0]);
    assert_eq!(parsed.small_fields[2].to_vec(), small[2]);
    assert_eq!(parsed.large_fields[0], large[0]);
    assert_eq!(parsed.large_fields[1], large[1]);
    assert_eq!(parsed.final_field.to_vec(), final_field);
    let mut bad_tail = masked.clone();
    bad_tail[1247] ^= 1;
    assert!(parse_key_material_fields(&bad_tail, &position_mask).is_err());

    let field = pattern(576, 0x22, 11);
    let masks = pattern(2304, 0x33, 5);
    let pool = prepare_mac_pair_sums(&field, &masks).unwrap();
    assert_eq!(hex(&pool), vectors["mac_pair_sums"].as_str().unwrap());
    let program = mac_control_program(&field).unwrap();
    let flat: Vec<u8> = program.iter().flat_map(|row| row.iter().copied()).collect();
    assert_eq!(hex(&flat), vectors["mac_control_program"].as_str().unwrap());
    let parameters = mac_parameters(&DECODER_CONSTANTS).unwrap();
    assert_eq!(hex(&parameters.word_bias), vectors["mac_word_bias"].as_str().unwrap());
    assert_eq!(parameters.rounds.len(), 8);
    assert!(prepare_mac_pair_sums(&field, &masks[..2303]).is_err());

    let observed: Vec<[u8; 4]> = vectors["observed_words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| from_hex(v.as_str().unwrap()).try_into().unwrap())
        .collect();
    let recovered = recover_mac_key_from_second_words(&observed).unwrap();
    assert_eq!(hex(&recovered), vectors["recovered_mac_key"].as_str().unwrap());
    let mut tampered = observed.clone();
    tampered[0][0] ^= 1;
    assert!(recover_mac_key_from_second_words(&tampered).is_err());
}

#[test]
fn sap_session_framing_errors_and_driver_error_paths() {
    let container = fixture_bytes("sap_cert_container.bin");
    let entropy = fixed_entropy();
    let mut session = SapSession::new(&container, Some(&entropy), 66).unwrap();
    assert!(session.finish(&vec![0u8; 1427]).is_err());
    let mut wrong_magic = vec![0u8; 1428];
    wrong_magic[0] = 2;
    wrong_magic[17] = 1;
    assert!(session.finish(&wrong_magic).is_err());
    assert!(!session.ready());
    let bad_entropy = SapEntropy {
        initial: vec![0u8; 103],
        ..entropy.clone()
    };
    assert!(SapSession::new(&container, Some(&bad_entropy), 66).is_err());

    assert_eq!(sap_content_type("android"), Some("application/x-apple-plist"));
    assert_eq!(sap_content_type("macos"), Some("application/x-plist"));
    assert_eq!(sap_content_type("windows"), Some("application/x-plist"));
    assert_eq!(sap_content_type("other"), None);

    let mut bag = BTreeMap::new();
    let headers = BTreeMap::new();
    let no_call = |_: &str, _: &str, _: &[u8], _: &BTreeMap<String, String>| {
        Ok((200u16, Vec::new()))
    };
    assert!(open_sap_session(no_call, &bag, &headers, 66, None, "other").is_err());
    assert!(open_sap_session(no_call, &bag, &headers, 66, None, "android")
        .unwrap_err()
        .to_string()
        .contains("missing the SAP endpoints"));
    bag.insert("sign-sap-setup-cert".into(), "https://example/cert".into());
    bag.insert("sign-sap-setup".into(), "https://example/setup".into());

    let calls = std::cell::RefCell::new(Vec::new());
    let cert_plist = {
        let mut dict = plist::Dictionary::new();
        dict.insert(
            "sign-sap-setup-cert".into(),
            plist::Value::Data(container.clone()),
        );
        let mut out = Vec::new();
        plist::Value::Dictionary(dict).to_writer_xml(&mut out).unwrap();
        out
    };
    let http = |method: &str, url: &str, _body: &[u8], _h: &BTreeMap<String, String>| {
        calls.borrow_mut().push((method.to_owned(), url.to_owned()));
        if url.contains("/cert") {
            Ok((200u16, cert_plist.clone()))
        } else {
            Ok((500u16, Vec::new()))
        }
    };
    let error = open_sap_session(http, &bag, &headers, 66, Some(&entropy), "android").unwrap_err();
    assert!(error.to_string().contains("SAP setup HTTP 500"), "{error}");
    let recorded = calls.borrow();
    assert_eq!(recorded.len(), 3);
    assert_eq!(recorded[0].0, "GET");
    assert_eq!(recorded[0].1, reprise_auth::sap_driver::XP_REGISTER_URL);
    assert_eq!(recorded[1].1, "https://example/cert");
    assert_eq!(recorded[2].0, "POST");
    assert_eq!(recorded[2].1, "https://example/setup");

    let json_cert = {
        let encoded = BASE64_STANDARD.encode(&container);
        format!("{{\"sign-sap-setup-cert\":\"{encoded}\"}}").into_bytes()
    };
    let http_cert_403 = |_: &str, _: &str, _: &[u8], _: &BTreeMap<String, String>| {
        Ok((403u16, json_cert.clone()))
    };
    let error = open_sap_session(http_cert_403, &bag, &headers, 66, Some(&entropy), "macos")
        .unwrap_err();
    assert!(error.to_string().contains("SAP certificate HTTP 403"));
}
