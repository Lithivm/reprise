use reprise_auth::provisioning_hardware::{
    make_provisioning_hardware_digest, make_provisioning_hardware_seed,
    mix_provisioning_hardware_seed,
};

fn from_hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

fn fixture() -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("provisioning_vectors.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn hardware_seed_and_digest_match_hiro() {
    let data = fixture();
    let hardware = &data["hardware"];
    for case in hardware["cases"].as_array().unwrap() {
        let hardware_hash: [u8; 20] = from_hex(case["hardware_hash"].as_str().unwrap())
            .try_into()
            .unwrap();
        let seed_parameters: [u8; 128] = from_hex(case["seed_parameters"].as_str().unwrap())
            .try_into()
            .unwrap();
        let mixer_parameters: [u8; 128] = from_hex(case["mixer_parameters"].as_str().unwrap())
            .try_into()
            .unwrap();

        let seed = make_provisioning_hardware_seed(&hardware_hash, &seed_parameters);
        assert_eq!(seed, from_hex(case["seed"].as_str().unwrap()));
        let mixed = mix_provisioning_hardware_seed(&seed, &mixer_parameters).unwrap();
        assert_eq!(mixed, from_hex(case["mixed"].as_str().unwrap()));
    }
    for case in hardware["digests"].as_array().unwrap() {
        let hardware_hash: [u8; 20] = from_hex(case["hardware_hash"].as_str().unwrap())
            .try_into()
            .unwrap();
        let parameters: [u8; 256] = from_hex(case["parameters"].as_str().unwrap())
            .try_into()
            .unwrap();
        let digest = make_provisioning_hardware_digest(&hardware_hash, &parameters).unwrap();
        assert_eq!(digest.to_vec(), from_hex(case["digest"].as_str().unwrap()));
    }
}
