use reprise_auth::file_key::{
    assemble_file_key_md5_message, derive_file_key_digest, diffuse_file_key_input,
    fold_file_key_bytes, mix_file_key_input, mix_file_key_state, mutate_file_key_state,
    prepare_file_key_buffer, prepare_file_key_input, FILE_KEY_INITIAL_TABLES,
};
use reprise_auth::state_file::{
    compute_state_file_tag, decode_bound_state_file, decode_state_file_body,
    derive_state_file_body_key, derive_state_file_tag_key, parse_state_body, parse_state_file,
    state_file_profile_hash, state_parameters, verify_state_file_tag,
};
use reprise_auth::PROFILE_STORE;

fn pattern(length: usize, seed: u32, step: u32) -> Vec<u8> {
    (0..length)
        .map(|i| ((seed + i as u32 * step) & 0xFF) as u8)
        .collect()
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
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

const HARDWARE_DIGEST_CASES: [u32; 1] = [0];

fn hardware_digest() -> Vec<u8> {
    (0..20u32).map(|i| ((i * 3 + 7) & 0xFF) as u8).collect()
}

fn prefix() -> Vec<u8> {
    (0..24u32).map(|i| ((i * 11 + 2) & 0xFF) as u8).collect()
}

#[test]
fn file_key_matches_oracle_vectors() {
    let _ = HARDWARE_DIGEST_CASES;
    let hw = hardware_digest();
    let prefix = prefix();
    let binding = Some(0x12345678);

    let prepared = prepare_file_key_input(&hw, &prefix, binding).unwrap();
    assert_eq!(
        hex(&prepared),
        "0eb6860ac681cdc580fffeffe4ebe6f3f8e5f1d2d5cfddfce2f49bdb6a454443a6a0fa8784dee8ebe8c9c6cc2030620a30303635"
    );

    let diffused = diffuse_file_key_input(&prepared).unwrap();
    assert_eq!(
        hex(&diffused),
        "2a37224ee699ea3b04cd7cf1fe26fba0afa6a917ff191cb79910cf75aa266f15f9a927cfa1e4ddec425bdd396dbbc339555ccf35692b6b378be8510171416c58621890f72085fc3127c5b0fba195162b3c1228ea6681d6954d3d7f0a09e784494e7f24eade52d41b951fa08a0025e53f214f0caec3b4d94ad9762ef809e69994f8af9210673af8dc141251b35f1c90d36a4cd644364dec75678659c0395b786647af5545acb73f8a568c8eccd61a12d515fd49bf8b0ea57d1769e7b7a010d8cfb7ce3d92ef11a412637d9f5b81142903da8b9ef1d972d27e9ee68d1dab647cc35a18f00e7432a0f70411c616bcd12a6a7c2e51483b98bb6e70ae952fe71945d73f7801a052aedfb07bc20404b3238a44bbd65086f840c67fd9dec49a110ac8eebfca235fd6f308a1fb2476bdf009d2d6ac28d1b634e6c9c2176fb058cec5b6"
    );

    let state_array: [u8; 319] = diffused.try_into().unwrap();
    let (state, tables, reduced) =
        mutate_file_key_state(&state_array, &FILE_KEY_INITIAL_TABLES).unwrap();
    assert_eq!(
        hex(&state),
        "2a37224ee699ea3b04cd7cf1fe26fba0afa6a917ff191cb79910cf75aa263715f9a927cfa1e4ddec425bdd39d2bbc339555ccf35692b6b378be8510171416c584a1890f72085fc3127c5b0fba195162b3c1228ea6681d6954d3d7f0a09e75c499b7f24eadb48d41b951fa08a0025e53f214f0caec3b4d94ad9762ef809e69994f8af9210673af8dc141251b35f1c90d36a4cd644364dec00678659c0395b786647af5545acb73f8a568c8eccd61a126c15fd49bf8b0ea57d1769e7b7ce10d8cfb7ce3dc4ef11a412637d9f5b81142903da8b9ef1d972d2009ee68d1dab647cc35a18f09e7432a0f70411c616bcb02a6a7c2e51483b98bb6e7071952fe71945d73f7801a052aedfb07bc20404b3238a44bbd65086f840c67fd9dec49a110ac8eebfca235fd6f308a1fb2476bdf009d2d6ac28d1b634e6c9c2176fb058cec5b6"
    );
    assert_eq!(
        hex(&tables),
        "1ac632ae43632c25fc3901c5bf8ac8f7ac2e1ece00a81704f5dde0776026e41abd9c404b002a5ffdd21ac1cad6e2ab1c19ea04b5066037d9cdb14fd97f17000b4432649f38632034392035045e32312036382033302066332031382037372035302030629d61390a4e3036346164302034302063340565612066f0203732201c"
    );
    assert_eq!(hex(&reduced), "0f2778f2d50f1de55a25fd23cb2493f3");

    let mut reduced_vec = reduced.to_vec();
    fold_file_key_bytes(&mut reduced_vec, &tables[..64]).unwrap();
    fold_file_key_bytes(&mut reduced_vec, &tables[64..]).unwrap();
    fold_file_key_bytes(&mut reduced_vec, &state).unwrap();
    mix_file_key_input(&mut reduced_vec, 256).unwrap();
    assert_eq!(hex(&reduced_vec), "f85400661095d26fa0391625adfb0c6b");

    let digest = derive_file_key_digest(&hw, &prefix, binding).unwrap();
    assert_eq!(hex(&digest), "5556913f4216d0b838ee3788b0aba569");
    let unbound = derive_file_key_digest(&hw, &prefix, None).unwrap();
    assert_ne!(digest, unbound);

    prepare_file_key_buffer(&hw, &vec![0u8; 227], None).unwrap();
    assert!(prepare_file_key_buffer(&hw, &vec![0u8; 228], None).is_err());
    assert!(prepare_file_key_input(&vec![0u8; 19], &prefix, None).is_err());
    assert!(mix_file_key_state(&mut vec![0u8; 318], 1).is_err());
    assert!(mix_file_key_state(&mut vec![0u8; 319], 4 * 319 + 1).is_err());
    assert!(diffuse_file_key_input(&[]).is_err());
    assert!(fold_file_key_bytes(&mut [], &[1]).is_err());
    assert!(mix_file_key_input(&mut [], 1).is_err());
    assert!(mix_file_key_input(&mut [0u8; 16], 257).is_err());
    let message = assemble_file_key_md5_message(&hw, &prefix, &reduced, binding).unwrap();
    assert_eq!(message.len(), 255);
}

#[test]
fn state_file_bound_envelope_matches_reference_fixture() {
    assert_eq!(state_file_profile_hash("adi.pb").unwrap(), None);
    assert_eq!(
        state_file_profile_hash("adi-12345678.pb").unwrap(),
        Some(0x12345678)
    );
    assert!(state_file_profile_hash("adi-1234567.pb").is_err());
    assert!(state_file_profile_hash("other.pb").is_err());

    let hw_hash = pattern(20, 0x61, 7);
    let file_prefix = pattern(32, 0x81, 0x0B);
    let fk_unbound = derive_file_key_digest(&hw_hash, &file_prefix, None).unwrap();
    assert_eq!(hex(&fk_unbound), "11c73cce521bc5afdf4015f0b86188b1");
    let native_binding = 0x7F848D84u32;
    let fk_bound = derive_file_key_digest(&hw_hash, &file_prefix, Some(native_binding)).unwrap();
    assert_eq!(hex(&fk_bound), "fb53ccca5ec6b1745c3ce495c2dfc0cf");

    let data = fixture("ref_store_adi.pb");
    let view = parse_state_file(&data).unwrap();
    assert_eq!(view.version, 3);
    assert_eq!(view.prefix.len(), 32);
    assert_eq!(view.authentication_tag.len(), 20);
    let tag_key = derive_state_file_tag_key(&fk_unbound).unwrap();
    assert!(verify_state_file_tag(&data, &tag_key).unwrap());
    assert_eq!(
        compute_state_file_tag(&data, &tag_key).unwrap().to_vec(),
        view.authentication_tag
    );

    let body_bytes = decode_bound_state_file(&fk_unbound, &data).unwrap();
    let body = parse_state_body(&body_bytes).unwrap();
    assert_eq!(body.profile, PROFILE_STORE);
    assert_eq!(
        hex(&body.profile_data),
        "c5200925a754ce4f7efd2ed1d20d1af0a020d9d8d0d5dadfe4e9eef3f8fd02070c11161b20252a2f34393e43484d52575c61666b70757a7f84898e93"
    );
    assert_eq!(
        hex(&body.encrypted_seed),
        "f58bdb1dab9aecd327e9ada54111ca77323a3d8a2ce0254e891cf5e0c1a215d7"
    );
    assert_eq!(
        hex(&body.seed().unwrap()),
        "d580bc475fa1bb8e8eca86945b22d5ef9607d1f17d64c9788bccc2612f38a72b"
    );
    assert_eq!(body.secondary, fixture("store_sec_raw.bin"));

    let parameters = state_parameters();
    assert!(parameters.outer_tag > 0);
    assert_eq!(parameters.record_tags.len(), 6);
    let body_key = derive_state_file_body_key(&fk_unbound).unwrap();
    let direct = decode_state_file_body(&view.ciphertext, &body_key, &view.iv).unwrap();
    assert_eq!(direct, body_bytes);

    assert!(parse_state_file(&data[..60]).is_err());
    let mut bad_version = data.clone();
    bad_version[3] = 9;
    assert!(parse_state_file(&bad_version).is_err());
    assert!(decode_bound_state_file(&fk_bound, &data).is_err());
    let mut tampered = data.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(!verify_state_file_tag(&tampered, &tag_key).unwrap());
    assert!(parse_state_body(&[0u8; 17]).is_err());
    assert!(derive_state_file_tag_key(&[0u8; 15]).is_err());
    assert!(decode_state_file_body(&[0u8; 17], &body_key, &view.iv).is_err());
}
