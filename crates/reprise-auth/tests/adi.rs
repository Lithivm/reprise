use reprise_auth::adi_arithmetic::{
    arithmetic_hash, arithmetic_hash_compress, arithmetic_hash_round,
    arithmetic_hash_schedule_word, derive_arithmetic_hash_material, generate_store_otp,
};
use reprise_auth::adi_core::{
    aes_block_decrypt, aes_block_encrypt, android_hash, compute_otp_mac, expand_arithmetic_digest,
    generate_android_otp, machine_id_header, otp_envelope, otp_header, store_counter_message,
    time_counter,
};
use reprise_auth::adi_device::{
    android_secondary_parameters, decode_android_device_key, decode_android_final_round_key,
    decode_gsa_secondary, mix_android_key_state, ANDROID_KEY_OFFSETS, ANDROID_MIXING_POSITIONS,
    ANDROID_SECONDARY,
};
use reprise_auth::adi_mac::{
    decode_mac_device_key, decode_mac_final_round_key, generate_mac_otp, mac_hash,
    mac_secondary_parameters, mix_mac_key_state,
};
use reprise_auth::adi_state::{decode_state_seed, StateBody, PROFILE_GRANDSLAM, PROFILE_STORE};
use reprise_auth::adi_store::{
    decode_store_byte_maps, decode_store_device_key, decode_store_secondary,
};
use reprise_auth::backend::{
    add_round_key, aes_multiply, aes_substitute, expand_aes128_key, mix_columns,
    recover_aes128_key, shift_rows, sub_bytes, AES_SBOX, ROUND_CONSTANTS,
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

const COUNTER: u64 = 58123456;

fn seed() -> Vec<u8> {
    pattern(32, 0x10, 3)
}

fn dkey() -> Vec<u8> {
    pattern(16, 0xA0, 5)
}

fn msg56() -> Vec<u8> {
    pattern(56, 1, 7)
}

fn msg64() -> Vec<u8> {
    pattern(64, 2, 11)
}

#[test]
fn aes_backend_primitives_and_schedule_recovery() {
    let mut seen = std::collections::HashSet::new();
    for byte in AES_SBOX {
        assert!(seen.insert(byte));
    }
    assert_eq!(seen.len(), 256);
    assert_eq!(AES_SBOX[0x00], 0x63);
    assert_eq!(AES_SBOX[0x53], 0xED);
    assert_eq!(aes_multiply(0x57, 0x83), 0xC1);
    assert_eq!(aes_substitute(0x53), 0xED);
    assert_eq!(ROUND_CONSTANTS[0], 0x01);

    let key = from_hex("000102030405060708090a0b0c0d0e0f");
    let plain: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];
    let expected_cipher = from_hex("69c4e0d86a7b0430d8cdb78070b4c55a");
    let schedule = expand_aes128_key(&key).unwrap();
    let mut state = add_round_key(&plain.try_into().unwrap(), &schedule[0]);
    for round in 1..10 {
        state = add_round_key(&mix_columns(&shift_rows(&sub_bytes(&state))), &schedule[round]);
    }
    state = add_round_key(&shift_rows(&sub_bytes(&state)), &schedule[10]);
    assert_eq!(state.to_vec(), expected_cipher);

    for key in [
        from_hex("000102030405060708090a0b0c0d0e0f"),
        (0..16u8).collect::<Vec<_>>(),
        vec![0u8; 16],
        vec![0xFFu8; 16],
    ] {
        let schedule = expand_aes128_key(&key).unwrap();
        assert_eq!(recover_aes128_key(&schedule[10]).unwrap().to_vec(), key);
    }
    assert!(recover_aes128_key(&[0u8; 15]).is_err());
    assert!(expand_aes128_key(&[0u8; 15]).is_err());
    assert_eq!(aes_block_encrypt(&key, &plain).unwrap().to_vec(), expected_cipher);
    assert_eq!(
        aes_block_decrypt(&key, &expected_cipher).unwrap().to_vec(),
        plain.to_vec()
    );
}

#[test]
fn android_hash_and_otp_match_golden_vectors() {
    assert_eq!(
        hex(&android_hash(b"")),
        "7f687a5423b2726f8c71a5ca6526a811dcf58b70a8f0c87b21ac983c51cddf13"
    );
    assert_eq!(
        hex(&android_hash(&seed())),
        "1cc71e58d36d2b5d1ce43700c5e7415c80cfbd386fc471718c71848a9ee36c5f"
    );
    assert_eq!(
        hex(&android_hash(&msg56())),
        "386f3b76226b980e092e9ebfcad4193ea8ad94325ae41abd00beda09e63c43fd"
    );
    assert_eq!(
        hex(&generate_android_otp(&seed(), COUNTER, &dkey()).unwrap()),
        "03a391c4b08c8abfd959d057ef95e1c0"
    );
    assert_eq!(android_hash(b"hello").len(), 32);
    assert_ne!(android_hash(b"hello"), android_hash(b"hellp"));
    assert_eq!(android_hash(&[0u8; 200]).len(), 32);

    let expanded = expand_arithmetic_digest(&android_hash(b"x"));
    assert_eq!(expanded.len(), 64);
    assert_eq!(store_counter_message(&[0u8; 32], 12345).len(), 55);
    assert_eq!(
        hex(&store_counter_message(&seed(), COUNTER)),
        "42f40e58daec66f6ea56d2b65ab652564a1652f6da76d236ea56d2b65ab652564a1652f6da76d236ea56d2b65ab65256946a886e8c8200"
    );
    assert_eq!(time_counter(0).unwrap(), 0);
    assert_eq!(time_counter(29).unwrap(), 0);
    assert_eq!(time_counter(30).unwrap(), 1);
    assert_eq!(time_counter(59).unwrap(), 1);
    assert_eq!(time_counter((COUNTER * 30) as i64).unwrap(), COUNTER as u32);
    assert!(time_counter(-1).is_err());

    let mut hashes = [[0u8; 32]; 1];
    hashes[0] = [0u8; 32];
    assert!(compute_otp_mac(&hashes, &[0u8; 15]).is_err());
    let payload = generate_android_otp(&seed(), 100, &dkey()).unwrap();
    assert_eq!(otp_header(&payload, false, 4).len(), 32);
    assert_eq!(otp_header(&payload, true, 4).len(), 40);
    assert_eq!(machine_id_header(&[0u8; 60]).len(), 80);
    assert_eq!(
        otp_envelope(&payload, true, 4),
        [vec![0, 0, 0, 5, 0, 0, 0, 16], payload.to_vec(), vec![0, 0, 0, 4]].concat()
    );
    assert_eq!(
        otp_header(&payload, false, 4),
        base64_encode(&otp_envelope(&payload, false, 4))
    );
}

fn base64_encode(data: &[u8]) -> String {
    use base64::prelude::{Engine as _, BASE64_STANDARD};
    BASE64_STANDARD.encode(data)
}

#[test]
fn arithmetic_hash_and_store_otp_match_golden_vectors() {
    assert_eq!(
        hex(&arithmetic_hash(b"")),
        "39c6d81acbf53b6ff64dc92d84ba3a89b7f1f3964ac65dda8d41998e71c05b1c"
    );
    assert_eq!(
        hex(&arithmetic_hash(&seed())),
        "2aa746edbee390a8543afe5a49f8e6919373c19abecaab83150c1e3ec5398fc6"
    );
    assert_eq!(
        hex(&arithmetic_hash(&msg56())),
        "b8f8e82aef4973994274e0db580c3e9a645d27b76a807e84982a50f65a00cce3"
    );
    assert_eq!(
        hex(&arithmetic_hash(&msg64())),
        "0195e5ed57a6acece41b6d241547d93453715237d3b373bdaecd67b6e6a20568"
    );
    assert_eq!(
        hex(&expand_arithmetic_digest(&arithmetic_hash(&seed()))),
        "cc59107e08908047f5076f35db819bd1e7d5c4456c29a9a7a207595cacc05a56cc59107e08908047f5076f35db819bd1e7d5c4456c29a9a7a207595cacc05a56"
    );
    assert_eq!(
        hex(&generate_store_otp(&seed(), COUNTER, &dkey()).unwrap()),
        "06d0ea6c539a983abae5fe6d490ff293"
    );
    assert_ne!(arithmetic_hash(b"abc"), android_hash(b"abc"));
    assert!(arithmetic_hash_compress(&[0u32; 8], &[0u8; 63]).is_err());
    let state = arithmetic_hash_round(&[0xFFFFFFFF; 8], 0xFFFFFFFF, 0xFFFFFFFF);
    assert_eq!(state.len(), 8);
    let scheduled = arithmetic_hash_schedule_word(0xFFFFFFFF, 0x12345678, 0, 0x87654321);
    assert_eq!(scheduled, scheduled & 0xFFFFFFFF);
    let material = derive_arithmetic_hash_material(&seed(), COUNTER);
    assert_eq!(material.len(), 3);
    for digest in material {
        assert_eq!(digest.len(), 32);
    }
    for length in [55usize, 56, 64, 200] {
        assert_eq!(arithmetic_hash(&(0..length).map(|i| i as u8).collect::<Vec<_>>()).len(), 32);
    }
    let store_otp = generate_store_otp(&seed(), COUNTER, &dkey()).unwrap();
    let android_otp = generate_android_otp(&seed(), COUNTER, &dkey()).unwrap();
    assert_ne!(store_otp, android_otp);
}

#[test]
fn store_secondary_and_device_key_match_golden_vectors() {
    let raw = pattern(272, 0x21, 0x1D);
    let decoded = decode_store_secondary(&raw).unwrap();
    assert_eq!(
        hex(&decoded),
        "70ed10510be50c1b4b528e25a5afa2c42d21b5a10e18270b59f123202ed954767caee47eeef8bfd52367e4706f2c9fffefcbfcc636ce2093ca5e2dbefed578ca95a6203b6ce5bf6c156c865f9482579b64b86d486db71f202ad09ccd9eb835fa702bcbace78afca7de17ee9772eea5d25a979142ede823991190f7c6d253636c87cf45b0f770b42347e7e516adc3d0eb10482e19c89e76270e69b174573e98945a5e45bbb3c5318796fc59b05861b1d742b029543c0e082c33f3b75c593fb0a97687ecd36912db91245f25b8558afe122b046a4311cdf3646e2c54fb887b3837be2bd7812272824483a4310a49f29abcb0b80368a5e9ebd1e25849c567f01f1cdc6fdbd74cb4760b14a16439061f0a7f"
    );
    assert_eq!(
        hex(&decode_store_device_key(&decoded).unwrap()),
        "a1d9fe8fa1e80a73cc8a4069f30d0d15"
    );
    assert_eq!(
        hex(&decode_store_device_key(&raw).unwrap()),
        "0283dd82796277f00d824a258b403cc8"
    );
    assert!(decode_store_secondary(&raw[..271]).is_err());
    assert!(decode_store_device_key(&[0u8; 271]).is_err());
    assert!(decode_store_byte_maps(&[0u8; 63]).is_err());
    let maps = decode_store_byte_maps(&[0u8; 64]).unwrap();
    assert_eq!(maps.len(), 8);
}

#[test]
fn android_and_mac_gsa_primitives_match_golden_vectors() {
    assert_eq!(ANDROID_SECONDARY.len(), 80);
    assert_eq!(ANDROID_KEY_OFFSETS.len(), 16);
    assert_eq!(ANDROID_MIXING_POSITIONS.len(), 368);
    let params = android_secondary_parameters();
    assert_eq!(params.key.len(), 16);
    assert_eq!(params.iv.len(), 16);
    assert_eq!(params.whitening.len(), 16);
    assert_eq!(params.output_maps.len(), 4);

    let data: Vec<u8> = (0..256).map(|i| i as u8).chain((0..256).map(|i| i as u8)).chain((0..256).map(|i| i as u8)).collect();
    let decoded = decode_gsa_secondary(&data[..384], &params).unwrap();
    assert_eq!(decoded.len(), 384);
    assert_eq!(decoded, decode_gsa_secondary(&data[..384], &params).unwrap());
    assert!(decode_gsa_secondary(&[0u8; 17], &params).is_err());

    let state: Vec<u8> = (0..384).map(|i| ((i * 5) & 0xFF) as u8).collect();
    let mixed = mix_android_key_state(&state).unwrap();
    assert_eq!(mixed.len(), 384);
    assert_ne!(mixed, state);
    assert!(mix_android_key_state(&[0u8; 383]).is_err());

    let android_raw = pattern(384, 0x33, 0x17);
    assert_eq!(
        hex(&decode_android_device_key(&android_raw).unwrap()),
        "e32031b11bebd23803c08d45ae7a6087"
    );
    assert_eq!(decode_android_final_round_key(&[0u8; 384]).unwrap().len(), 16);
    let opaque: Vec<u8> = (0..384).map(|i| ((i * 11) & 0xFF) as u8).collect();
    let key = decode_android_device_key(&opaque).unwrap();
    assert_eq!(key, decode_android_device_key(&opaque).unwrap());
    assert_ne!(
        decode_android_device_key(&[0u8; 384]).unwrap(),
        decode_android_device_key(&[1u8; 384]).unwrap()
    );

    assert_eq!(
        hex(&mac_hash(b"")),
        "c3ffca58138e34d09f315a83223c1e3fd1de82be822dd28dc219eaf126ec2721"
    );
    assert_eq!(
        hex(&mac_hash(&seed())),
        "7e071fe2157504f8e767597a1d69cfb0edc03bbe9e689b1113d97b544dd8d300"
    );
    assert_eq!(
        hex(&mac_hash(&msg56())),
        "4676ed8ef250fcbda9b3f4317bbe4fe0658ed450f58b6dacde3a9ff39e84ea9c"
    );
    assert_eq!(
        hex(&generate_mac_otp(&seed(), COUNTER, &dkey()).unwrap()),
        "a1dd793815ed3b413ba86acaffa28f8f"
    );
    let mac_raw = pattern(400, 0x45, 0x13);
    assert_eq!(
        hex(&decode_mac_device_key(&mac_raw).unwrap()),
        "edd791a11e609a65610751c52f8c42f2"
    );
    let mac_params = mac_secondary_parameters();
    assert_eq!(mac_params.key.len(), 16);
    let mac_state: Vec<u8> = (0..400).map(|i| ((i * 7) & 0xFF) as u8).collect();
    let mixed = mix_mac_key_state(&mac_state).unwrap();
    assert_eq!(mixed.len(), 400);
    assert_eq!(decode_mac_final_round_key(&mixed).unwrap().len(), 16);
    assert!(mix_mac_key_state(&[0u8; 399]).is_err());
    assert!(decode_mac_device_key(&[0u8; 399]).is_err());
}

#[test]
fn state_body_seed_and_dict_roundtrip() {
    let key = (0..16u8).collect::<Vec<_>>();
    let iv = (16..32u8).collect::<Vec<_>>();
    let seed: Vec<u8> = (0..32u8).collect();
    let mut ciphertext = vec![0u8; 32];
    let mut previous = iv.clone();
    for offset in (0..32).step_by(16) {
        let block: Vec<u8> = seed[offset..offset + 16]
            .iter()
            .zip(&previous)
            .map(|(a, b)| a ^ b)
            .collect();
        previous = aes_block_encrypt(&key, &block).unwrap().to_vec();
        ciphertext[offset..offset + 16].copy_from_slice(&previous);
    }
    assert_eq!(
        decode_state_seed(&ciphertext, &key, &iv).unwrap().to_vec(),
        seed
    );
    assert!(decode_state_seed(&[0u8; 31], &key, &iv).is_err());

    let body = StateBody {
        profile: PROFILE_STORE,
        profile_data: (0..60u8).collect(),
        secondary: (0..272).map(|i| (i & 0xFF) as u8).collect(),
        encrypted_seed: (0..32u8).collect(),
        extra_data: vec![0u8; 8],
        option: Some(7),
    };
    body.validate().unwrap();
    let restored = StateBody::from_dict(&body.to_dict()).unwrap();
    assert_eq!(restored, body);

    let bad_store = StateBody {
        secondary: vec![0u8; 384],
        ..body.clone()
    };
    assert!(bad_store.validate().is_err());
    let unknown_profile = StateBody {
        profile: 1,
        ..body.clone()
    };
    assert!(unknown_profile.validate().is_err());
    let invalid_gsa = StateBody {
        profile: PROFILE_GRANDSLAM,
        secondary: vec![0u8; 272],
        ..body
    };
    assert!(invalid_gsa.validate().is_err());
    let valid_gsa = StateBody {
        profile: PROFILE_GRANDSLAM,
        secondary: vec![0u8; 208],
        profile_data: vec![0u8; 60],
        encrypted_seed: vec![0u8; 32],
        extra_data: vec![0u8; 8],
        option: None,
    };
    valid_gsa.validate().unwrap();
    let restored = StateBody::from_dict(&valid_gsa.to_dict()).unwrap();
    assert_eq!(restored, valid_gsa);
}
