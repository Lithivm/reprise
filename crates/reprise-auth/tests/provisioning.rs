use reprise_auth::adi_state::StateBody;
use reprise_auth::provisioning::{
    derive_end_payload_key, EndParameters, ResponseKeyParameters,
};
use reprise_auth::provisioning_messages::{
    assemble_cpim, decrypt_digest_parameter, encrypt_input, encrypt_response_body, make_body,
    make_payload, payload_digest, BodyEntropy, CipherParameters,
};
use reprise_auth::provisioning_session::{
    hardware_tag, make_selector_input, parse_end_parameters, parse_selector_source,
    parse_start_parameters, take_selector_entropy, verify_challenge,
    GrandSlamProvisioningSession, StoreProvisioningSession, PLATFORM_ANDROID, PLATFORM_MAC,
    PLATFORM_WINDOWS,
};

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

fn array<const N: usize>(value: &serde_json::Value) -> [u8; N] {
    from_hex(value.as_str().unwrap()).try_into().unwrap()
}

fn fixture() -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("provisioning_vectors.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn entropy_from(raw: &[u8]) -> BodyEntropy {
    BodyEntropy {
        session_random: raw[..32].to_vec(),
        first_nonce: raw[32..52].to_vec(),
        second_nonce: raw[52..72].to_vec(),
        padding: raw[72..84].to_vec(),
    }
}

fn assert_response_key(actual: &ResponseKeyParameters, expected: &serde_json::Value) {
    let codecs = expected["input_matrix_codecs"].as_array().unwrap();
    assert_eq!(codecs.len(), 4);
    for (codec, expected_codec) in actual.input_matrix_codecs.iter().zip(codecs) {
        assert_eq!(codec.offset, expected_codec["offset"].as_u64().unwrap() as u8);
        assert_eq!(
            codec.basis_offset.to_vec(),
            from_hex(expected_codec["basis_offset"].as_str().unwrap())
        );
        let columns = expected_codec["columns"].as_array().unwrap();
        for (column, expected_column) in codec.columns.iter().zip(columns) {
            assert_eq!(
                column.source_byte,
                expected_column["source_byte"].as_u64().unwrap() as u8
            );
            assert_eq!(
                column.row_mask,
                expected_column["row_mask"].as_u64().unwrap() as u8
            );
            assert_eq!(
                column.column_map.to_vec(),
                from_hex(expected_column["column_map"].as_str().unwrap())
            );
        }
    }
    for (actual_map, expected_map) in actual
        .encoded_key_maps
        .iter()
        .zip(expected["encoded_key_maps"].as_array().unwrap())
    {
        assert_eq!(actual_map.to_vec(), from_hex(expected_map.as_str().unwrap()));
    }
    for (actual_map, expected_map) in actual
        .decoded_key_maps
        .iter()
        .zip(expected["decoded_key_maps"].as_array().unwrap())
    {
        assert_eq!(actual_map.to_vec(), from_hex(expected_map.as_str().unwrap()));
    }
    assert_eq!(
        actual.round_key_masks.to_vec(),
        from_hex(expected["round_key_masks"].as_str().unwrap())
    );
}

fn assert_state(actual: &StateBody, expected: &serde_json::Value) {
    assert_eq!(actual.profile, expected["profile"].as_u64().unwrap());
    assert_eq!(
        actual.profile_data,
        from_hex(expected["profile_data"].as_str().unwrap())
    );
    assert_eq!(
        actual.secondary,
        from_hex(expected["secondary"].as_str().unwrap())
    );
    assert_eq!(
        actual.encrypted_seed,
        from_hex(expected["encrypted_seed"].as_str().unwrap())
    );
    assert_eq!(
        actual.seed().unwrap().to_vec(),
        from_hex(expected["seed"].as_str().unwrap())
    );
    assert_eq!(
        actual.extra_data,
        from_hex(expected["extra_data"].as_str().unwrap())
    );
}

#[test]
fn message_helpers_match_hiro() {
    let data = fixture();
    let messages = &data["messages"];
    let entropy = entropy_from(&from_hex(messages["entropy"].as_str().unwrap()));

    let body = messages["body"].clone();
    let out = make_body(
        &from_hex(body["encrypted_material"].as_str().unwrap()),
        &from_hex(body["device_tag"].as_str().unwrap()),
        &entropy,
        body["dsid"].as_u64().unwrap(),
        body["seconds"].as_u64().unwrap(),
        body["platform"].as_u64().unwrap() as u32,
    )
    .unwrap();
    assert_eq!(out, from_hex(body["out"].as_str().unwrap()));

    let section = &messages["encrypt_input"];
    let parameters = CipherParameters {
        key: from_hex(section["key"].as_str().unwrap()),
        iv: from_hex(section["iv"].as_str().unwrap()),
        input_mask: from_hex(section["input_mask"].as_str().unwrap()),
    };
    let out = encrypt_input(&from_hex(section["data"].as_str().unwrap()), &parameters).unwrap();
    assert_eq!(out, from_hex(section["out"].as_str().unwrap()));

    let section = &messages["assemble_cpim"];
    let out = assemble_cpim(
        &from_hex(section["nonce"].as_str().unwrap()),
        &from_hex(section["response"].as_str().unwrap()),
        &from_hex(section["echoed"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(out, from_hex(section["out"].as_str().unwrap()));

    let section = &messages["decrypt_digest_parameter"];
    let out = decrypt_digest_parameter(
        &from_hex(section["ciphertext"].as_str().unwrap()),
        &from_hex(section["key"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(out.to_vec(), from_hex(section["out"].as_str().unwrap()));

    let section = &messages["payload"];
    let ciphertext = from_hex(section["ciphertext"].as_str().unwrap());
    let parameter = from_hex(section["parameter"].as_str().unwrap());
    let suffix = from_hex(section["suffix"].as_str().unwrap());
    let digest = payload_digest(&ciphertext, &parameter, &suffix).unwrap();
    assert_eq!(digest.to_vec(), from_hex(section["digest"].as_str().unwrap()));
    let out = make_payload(&ciphertext, &parameter, &suffix).unwrap();
    assert_eq!(out, from_hex(section["out"].as_str().unwrap()));

    let section = &messages["encrypt_response_body"];
    let out = encrypt_response_body(
        &from_hex(section["plaintext"].as_str().unwrap()),
        &from_hex(section["key"].as_str().unwrap()),
        &from_hex(section["nonce"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(out, from_hex(section["out"].as_str().unwrap()));
}

#[test]
fn session_parameters_and_helpers_match_hiro() {
    let data = fixture();
    let session = &data["session"];
    let start = parse_start_parameters().unwrap();
    let end = parse_end_parameters().unwrap();
    let start_expected = &session["start"];
    assert_eq!(
        start.selector.key.to_vec(),
        from_hex(start_expected["selector"]["key"].as_str().unwrap())
    );
    assert_eq!(
        start.selector.iv.to_vec(),
        from_hex(start_expected["selector"]["iv"].as_str().unwrap())
    );
    assert_eq!(
        start.selector.input_mask.to_vec(),
        from_hex(start_expected["selector"]["input_mask"].as_str().unwrap())
    );
    assert_eq!(
        start.hardware.to_vec(),
        from_hex(start_expected["hardware"].as_str().unwrap())
    );
    assert_eq!(
        start.spim.key.to_vec(),
        from_hex(start_expected["spim"]["key"].as_str().unwrap())
    );
    assert_eq!(
        start.spim.iv.to_vec(),
        from_hex(start_expected["spim"]["iv"].as_str().unwrap())
    );
    assert_response_key(&start.response_key, &start_expected["response_key"]);
    assert_eq!(
        start.hash_suffix.to_vec(),
        from_hex(start_expected["hash_suffix"].as_str().unwrap())
    );
    assert_eq!(
        start.digest_key.to_vec(),
        from_hex(start_expected["digest_key"].as_str().unwrap())
    );

    let end_expected = &session["end"];
    assert_eq!(
        end.spim.key.to_vec(),
        from_hex(end_expected["spim"]["key"].as_str().unwrap())
    );
    assert_eq!(
        end.spim.iv.to_vec(),
        from_hex(end_expected["spim"]["iv"].as_str().unwrap())
    );
    assert_response_key(&end.response_key, &end_expected["response_key"]);
    assert_eq!(
        end.key_derivation_key.to_vec(),
        from_hex(end_expected["key_derivation_key"].as_str().unwrap())
    );
    assert_eq!(
        end.authentication_key.to_vec(),
        from_hex(end_expected["authentication_key"].as_str().unwrap())
    );

    let (selector_key, selector_iv) = parse_selector_source().unwrap();
    assert_eq!(
        selector_key.to_vec(),
        from_hex(session["selector_source"]["key"].as_str().unwrap())
    );
    assert_eq!(
        selector_iv.to_vec(),
        from_hex(session["selector_source"]["iv"].as_str().unwrap())
    );

    let selector_random = from_hex(session["selector_random"].as_str().unwrap());
    let selected = take_selector_entropy(&selector_random).unwrap();
    assert!(selected.iter().all(|&value| value != 0));
    let selector_input = make_selector_input(
        &selected,
        &selector_key,
        &selector_iv,
        &start.selector.input_mask,
    )
    .unwrap();
    assert_eq!(
        selector_input,
        from_hex(session["selector_input"].as_str().unwrap())
    );

    let hardware_hash: [u8; 20] = array(&session["hardware_hash"]);
    assert_eq!(
        hardware_tag(&hardware_hash, &start.hardware).unwrap().to_vec(),
        from_hex(session["hardware_tag"].as_str().unwrap())
    );

    let challenge = from_hex(session["challenge"].as_str().unwrap());
    assert!(verify_challenge(&challenge, &end.authentication_key));
    assert!(!verify_challenge(
        &challenge[..challenge.len() - 23],
        &end.authentication_key
    ));
    let mut tampered = challenge.clone();
    tampered[324] ^= 0xFF;
    assert!(!verify_challenge(&tampered, &end.authentication_key));

    let trust_key = from_hex(session["trust_key"].as_str().unwrap());
    let end_payload = EndParameters {
        spim: end.spim.clone(),
        response_key: end.response_key.clone(),
        key_derivation_key: end.key_derivation_key,
    };
    let payload_key = derive_end_payload_key(&challenge[8..248], &trust_key, &end_payload).unwrap();
    assert_eq!(
        payload_key.to_vec(),
        from_hex(session["payload_key"].as_str().unwrap())
    );
}

#[test]
fn store_session_roundtrip_matches_hiro() {
    let data = fixture();
    let session = &data["session"];
    let entropy = entropy_from(&from_hex(session["entropy"].as_str().unwrap()));
    let hardware_hash: [u8; 20] = array(&session["hardware_hash"]);
    let nonce = from_hex(session["nonce"].as_str().unwrap());
    let seconds = session["seconds"].as_u64().unwrap();
    let challenge = from_hex(session["challenge"].as_str().unwrap());
    let selector_random = from_hex(session["selector_random"].as_str().unwrap());
    let trust_key = from_hex(session["trust_key"].as_str().unwrap());

    let store = StoreProvisioningSession::new(
        &challenge,
        &selector_random,
        &hardware_hash,
        &entropy,
        &nonce,
        seconds,
    )
    .unwrap();
    assert_eq!(
        store.request(),
        &from_hex(session["store"]["request"].as_str().unwrap())[..]
    );
    let state = store
        .finish(
            &from_hex(session["store"]["ptm"].as_str().unwrap()),
            &trust_key,
        )
        .unwrap();
    assert_state(&state, &session["store"]["state"]);
}

#[test]
fn grandslam_sessions_match_hiro() {
    let data = fixture();
    let session = &data["session"];
    let entropy = entropy_from(&from_hex(session["entropy"].as_str().unwrap()));
    let hardware_hash: [u8; 20] = array(&session["hardware_hash"]);
    let nonce = from_hex(session["nonce"].as_str().unwrap());
    let seconds = session["seconds"].as_u64().unwrap();
    let challenge = from_hex(session["challenge"].as_str().unwrap());
    let selector_random = from_hex(session["selector_random"].as_str().unwrap());
    let trust_key = from_hex(session["trust_key"].as_str().unwrap());

    for case in session["gsa"].as_array().unwrap() {
        let platform = case["platform"].as_u64().unwrap() as u32;
        assert!([PLATFORM_MAC, PLATFORM_WINDOWS, PLATFORM_ANDROID].contains(&platform));
        let gsa = GrandSlamProvisioningSession::new(
            &challenge,
            &selector_random,
            &hardware_hash,
            &entropy,
            &nonce,
            seconds,
            platform,
        )
        .unwrap();
        assert_eq!(gsa.platform(), platform);
        assert_eq!(
            gsa.request(),
            &from_hex(case["request"].as_str().unwrap())[..]
        );
        let state = gsa
            .finish(&from_hex(case["ptm"].as_str().unwrap()), &trust_key)
            .unwrap();
        assert_state(&state, &case["state"]);
    }
}

#[test]
fn session_rejects_tampered_challenge() {
    let data = fixture();
    let session = &data["session"];
    let entropy = entropy_from(&from_hex(session["entropy"].as_str().unwrap()));
    let hardware_hash: [u8; 20] = array(&session["hardware_hash"]);
    let nonce = from_hex(session["nonce"].as_str().unwrap());
    let seconds = session["seconds"].as_u64().unwrap();
    let mut challenge = from_hex(session["challenge"].as_str().unwrap());
    challenge[324] ^= 0xFF;
    let selector_random = from_hex(session["selector_random"].as_str().unwrap());
    let error = GrandSlamProvisioningSession::new(
        &challenge,
        &selector_random,
        &hardware_hash,
        &entropy,
        &nonce,
        seconds,
        PLATFORM_WINDOWS,
    )
    .unwrap_err();
    assert!(error.to_string().contains("SPIM challenge"));
}

#[test]
fn invert_provisioning_byte_map_roundtrip() {
    use reprise_auth::provisioning::{apply_linear, invert_provisioning_byte_map};
    let basis = [1u8, 2, 4, 8, 16, 32, 64, 128];
    let inverse = invert_provisioning_byte_map(&basis).unwrap();
    for value in 0..=255u8 {
        assert_eq!(apply_linear(&inverse, apply_linear(&basis, value)), value);
    }
    assert!(invert_provisioning_byte_map(&[0u8; 8]).is_err());
}
