//! Generator / options / fields / device_auth tests against kotone-generated fixtures.

use std::path::PathBuf;

use reprise_crypto::container::{self, ParseSpcOptions, SPC_V2_VERSION, SPC_V3_VERSION};
use reprise_crypto::device_auth;
use reprise_crypto::fields;
use reprise_crypto::generator::{
    self, SpcRequest, V3VideoRequest, SEED_EXT, SEED_SPCK, SEED_TLLV, SEED_TLLV_OPTIONS,
};
use reprise_crypto::options::{self, SpcTllvOptions};
use reprise_crypto::pyrandom::PyRandom;
use reprise_crypto::tllv;

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn hex(s: &str) -> Vec<u8> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..cleaned.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn pyrandom_matches_cpython_probes() {
    let text = String::from_utf8(fixture("pyrandom_probes.txt")).unwrap();
    let mut count = 0;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() != 4 {
            continue;
        }
        let seed: u64 = parts[0].parse().unwrap();
        let constant: u64 = parts[1].parse().unwrap();
        let n: usize = parts[2].parse().unwrap();
        let expected = hex(parts[3]);
        let mut rng = PyRandom::new(seed ^ constant);
        let got = rng.randbytes(n);
        assert_eq!(got, expected, "PyRandom({seed} ^ {constant}).randbytes({n})");
        count += 1;
    }
    assert_eq!(count, 4);
}

#[test]
fn generator_seed99_matches_kotone_tllv() {
    let bundle = fixture("cert_bundle.der");
    let mut req = SpcRequest::new(bundle.clone(), "skd://example.invalid/p7/c2");
    req.adam_id = 7;
    req.now = Some(1_700_000_000);
    req.seed = Some(99);
    let res = generator::generate(&req).unwrap();

    assert_eq!(res.tllv, fixture("generator_seed99_tllv.bin"));
    assert_eq!(res.summary.movie_id, 0x4c72_ecac_eb5d_35c6);
    assert!(!res.summary.r2.is_empty());
    assert_eq!(
        res.summary.dask.to_vec(),
        hex("a16952d354de42d1070bec797c7ac536")
    );
    assert_eq!(
        res.summary.r1_integrity.to_vec(),
        hex("81d5eae1344b68c5fba4cd8e0863a1b0")
    );
    assert_eq!(res.summary.payload_len, 6256);
    assert!(res.summary.self_check_valid);
    assert_eq!(res.summary.tllv_semantic_blocks, 19);
    assert_eq!(res.summary.header_len, 304);

    let blocks = tllv::parse_tllv_stream(&res.tllv).unwrap();
    let semantic: Vec<u64> = blocks
        .iter()
        .filter(|b| b.is_semantic())
        .map(|b| b.tag)
        .collect();
    assert_eq!(semantic, tllv::ALL_SEMANTIC_TAGS.to_vec());

    let spck: [u8; 16] = PyRandom::new(99 ^ SEED_SPCK).randbytes(16).try_into().unwrap();
    let parsed = container::parse_spc(
        &res.data,
        ParseSpcOptions {
            expected_cert_der: Some(&bundle),
            spck: Some(spck),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(parsed.valid, "{:?}", parsed.checks);
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(res.tllv.as_slice()));

    // Fresh per-call OAEP salt: wrappedKey differs across two identical generated messages.
    let res2 = generator::generate(&req).unwrap();
    assert_eq!(res.tllv, res2.tllv);
    assert_ne!(res.data[24..280], res2.data[24..280]);
}

#[test]
fn generator_apply_windows_options_seed23_matches_kotone() {
    let bundle = fixture("cert_bundle.der");
    let spck = [0x55u8; 16];
    let mut req = SpcRequest::new(bundle.clone(), "skd://example.invalid/p1/c2");
    req.adam_id = 42;
    req.spck = Some(spck.to_vec());
    req.seed = Some(23);
    req.now = Some(1_700_000_000);
    let base = generator::generate(&req).unwrap();
    assert_eq!(base.tllv, fixture("generator_seed23_base_tllv.bin"));

    let mut win_opts = SpcTllvOptions::windows_client();
    win_opts.windows_ext_context = Some(SpcTllvOptions::encode_windows_ext_context_value(
        0x1122_3344_5566_7788,
        options::WINDOWS_EXT_CONTEXT_MAGIC,
        0,
        &[],
    ));
    let mut os = rand::rngs::OsRng;
    let (rebuilt, aligned) = generator::apply_tllv_options(
        &base.data,
        &bundle,
        &spck,
        &win_opts,
        Some(23),
        SPC_V2_VERSION,
        &mut os,
    )
    .unwrap();
    assert_eq!(aligned, fixture("generator_seed23_windows_aligned.bin"));

    let parsed = container::parse_spc(
        &rebuilt,
        ParseSpcOptions {
            expected_cert_der: Some(&bundle),
            spck: Some(spck),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(parsed.valid, "{:?}", parsed.checks);
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(aligned.as_slice()));

    let blocks = tllv::parse_tllv_stream(&aligned).unwrap();
    let tags: Vec<u64> = blocks.iter().map(|b| b.tag).collect();
    assert!(tags.contains(&tllv::TAG_WINDOWS_EXT_FLAGS));
    assert!(tags.contains(&tllv::TAG_WINDOWS_EXT_CONTEXT));
    assert!(tags.contains(&tllv::TAG_SUPPORTED_KEY_FORMATS));
}

fn macos_v3_opts(bundle: &[u8]) -> SpcTllvOptions {
    let dev_id = device_auth::encode_macos_device_identity_from_uuid(
        "A1B2C3D4-E5F6-4789-ABCD-0123456789AB",
        1,
        0,
        0x001A_0703,
    )
    .unwrap();
    let mut os = rand::rngs::OsRng;
    let ext_auth = device_auth::encode_ext_device_auth_block(
        None,
        Some(bundle),
        Some(&[0x11u8; 16]),
        Some(&[0x22u8; 32]),
        None,
        device_auth::EXT_DEVICE_AUTH_FLAGS,
        device_auth::EXT_DEVICE_AUTH_TYPE_MACOS,
        device_auth::EXT_DEVICE_AUTH_VERSION,
        &mut os,
    )
    .unwrap();
    let mac_ext: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut as_attest = vec![0x30, 0x82, 0x00, 0x20];
    as_attest.extend_from_slice(&[0x55u8; 32]);
    let as_chip: [u8; 28] = core::array::from_fn(|i| i as u8);
    let mut r2_v3 = vec![0x01u8];
    r2_v3.extend_from_slice(&[0x33u8; 20]);
    let mut sk_r1_v3 = options::SKR1_V3_VERSION_UUID.to_vec();
    sk_r1_v3.extend_from_slice(&[0x44u8; 80]);

    SpcTllvOptions::macos_v3_video(
        true,
        0x001A_0703,
        Some(0),
        2,
        Some(ext_auth),
        Some(dev_id.to_vec()),
        None,
        Some(mac_ext),
        Some(as_attest),
        Some(as_chip),
        Some(r2_v3),
        Some(sk_r1_v3),
    )
}

#[test]
fn generator_macos_v3_video_seed19_matches_kotone() {
    let bundle = fixture("cert_bundle.der");
    let opts = macos_v3_opts(&bundle);
    let mut req = V3VideoRequest {
        seed: Some(19),
        now: Some(1_700_000_000),
        tllv_options: Some(opts),
        ..Default::default()
    };
    req.protocol_version_used = 2;
    let mut os = rand::rngs::OsRng;
    let res = generator::build_spc_v3_video(
        &bundle,
        "skd://example.invalid/p1503996182/c2",
        6_798_854_408,
        &req,
        &mut os,
    )
    .unwrap();
    assert_eq!(res.tllv, fixture("generator_seed19_macos_v3_tllv.bin"));
    assert_eq!(res.summary.version, SPC_V3_VERSION);

    let spck: [u8; 16] = PyRandom::new(19 ^ SEED_SPCK).randbytes(16).try_into().unwrap();
    let private_key = container::private_key_from_pkcs8_der(&fixture("leaf_key_pkcs8.der")).unwrap();
    let parsed =
        container::parse_spc_v3_container(&res.data, Some(&bundle), None, Some(&private_key)).unwrap();
    assert!(parsed.valid, "{:?}", parsed.checks);
    assert_eq!(parsed.master_key, Some(spck));
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(res.tllv.as_slice()));

    let blocks = tllv::parse_tllv_stream(&res.tllv).unwrap();
    let by = |tag: u64| {
        blocks
            .iter()
            .find(|b| b.tag == tag)
            .unwrap_or_else(|| panic!("missing tag 0x{tag:016x}"))
            .value
            .clone()
    };
    assert_eq!(by(tllv::TAG_PROTOCOL_VERSION_USED), 2u32.to_be_bytes());
    assert_eq!(by(tllv::TAG_DEVICE_IDENTITY), macos_v3_opts(&bundle).device_identity.unwrap());
    assert_eq!(by(tllv::TAG_MACOS_PLATFORM_EXT), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        by(tllv::TAG_R2_V3),
        macos_v3_opts(&bundle).r2_v3.unwrap()
    );
    assert_eq!(
        by(tllv::TAG_SKR1_V3),
        macos_v3_opts(&bundle).sk_r1_v3.unwrap()
    );
    let tags: Vec<u64> = blocks.iter().map(|b| b.tag).collect();
    let pos = |tag: u64| tags.iter().position(|t| *t == tag).unwrap();
    assert!(pos(tllv::TAG_R2) < pos(tllv::TAG_R2_V3));
    assert!(pos(tllv::TAG_R2_V3) < pos(tllv::TAG_SKR1_V3));
}

#[test]
fn options_preset_golden_encodings() {
    let base = SpcTllvOptions::baseline();
    assert_eq!(base.security_level, options::SECURITY_LEVEL_BASELINE);
    assert_eq!(base.capabilities_low, options::CAPABILITIES_BASELINE);
    assert_eq!(base.protocol_versions_supported, vec![1]);
    assert!(base.encode_supported_key_formats().is_none());

    let reference = SpcTllvOptions::reference_client();
    assert_eq!(reference.device_type, Some(options::DEVICE_TYPE_MAC));
    assert_eq!(
        reference.encode_supported_key_formats().unwrap(),
        hex("00000001000000000000000358b38165af0e3d5ac548fe97476b5220657f8b8da628ef83")
    );

    let win = SpcTllvOptions::windows_client();
    assert_eq!(
        win.encode_security_level_report(),
        hex("00000001000000004e7fd92421d588b400000000")
    );
    assert_eq!(
        win.encode_capabilities(),
        hex("0000000000000000000000000000007f")
    );
    assert_eq!(win.encode_protocol_version_used().unwrap(), hex("00000001"));
    assert_eq!(
        win.encode_protocol_versions_supported().unwrap(),
        hex("000000010000000200000004")
    );
    assert_eq!(
        win.encode_supported_key_formats().unwrap(),
        hex("000000010000000000000003ffffffffaf0e3d5a00000000476b5220ffffffffa628ef83")
    );
    assert_eq!(
        win.encode_device_info().unwrap(),
        hex("fffffffff1832ac90000000000000001")
    );
    assert!(win.encode_streaming_indicator().is_none());
    assert_eq!(
        SpcTllvOptions {
            streaming_indicator: Some(options::STREAMING_INDICATOR_AIRPLAY),
            ..SpcTllvOptions::default()
        }
        .encode_streaming_indicator()
        .unwrap(),
        hex("abb0256a31843974")
    );
    assert_eq!(
        SpcTllvOptions {
            streaming_indicator: Some(options::STREAMING_INDICATOR_AV_ADAPTER),
            ..SpcTllvOptions::default()
        }
        .encode_streaming_indicator()
        .unwrap(),
        hex("b25e8adbee01f4d5")
    );
    assert_eq!(win.encode_windows_ext_flags().unwrap(), hex("00000000"));
    assert_eq!(
        SpcTllvOptions::encode_windows_ext_context_value(
            0x0102_0304_0506_0708,
            options::WINDOWS_EXT_CONTEXT_MAGIC,
            0,
            &[]
        ),
        hex("87e5ac0800000000010203040506070800000000")
    );

    let mac_main = SpcTllvOptions::macos_client_default();
    assert_eq!(mac_main.security_level, options::SECURITY_LEVEL_MAIN);
    assert_eq!(mac_main.capabilities_low, options::CAPABILITIES_MAIN);
    assert_eq!(mac_main.device_type, Some(options::DEVICE_TYPE_MAC));
    assert_eq!(mac_main.protocol_versions_supported, vec![1, 2, 4]);
    assert_eq!(mac_main.kext_deny_list_version, Some(0));
    assert_eq!(
        mac_main.encode_supported_key_formats().unwrap(),
        hex("00000001000000000000000358b38165af0e3d5ac548fe97476b5220657f8b8da628ef83")
    );
    let mac_sw = SpcTllvOptions::macos_client(
        false,
        0x001A_0703,
        Some(0),
        1,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    );
    assert_eq!(mac_sw.security_level, options::SECURITY_LEVEL_BASELINE);
    assert_eq!(mac_sw.capabilities_low, options::CAPABILITIES_BASELINE);
}

#[test]
fn fields_ext_device_auth_roundtrip() {
    let bundle = fixture("cert_bundle.der");
    let mut rng = PyRandom::new(3);
    let body = fields::build_ext_device_auth_body(&bundle, None, None, &mut rng).unwrap();
    assert_eq!(body.len(), 80);
    let check = fields::decrypt_ext_device_auth_body(&body, Some(&bundle)).unwrap();
    assert!(check.valid, "{:?}", check);
    assert_eq!(check.cert_hash_ok, Some(true));

    // Deterministic against the same PyRandom stream.
    let mut rng2 = PyRandom::new(3);
    let body2 = fields::build_ext_device_auth_body(&bundle, None, None, &mut rng2).unwrap();
    assert_eq!(body, body2);

    // Wrong cert must fail the cert hash check (build a second bundle by mutating leaf CN? skip:
    // use a tampered body instead and flip cert_hash_ok via different cert bytes).
    let mut other = bundle.clone();
    let last = other.len() - 1;
    other[last] ^= 0x01;
    let wrong = fields::decrypt_ext_device_auth_body(&body, Some(&other));
    match wrong {
        Ok(c) => assert!(!c.valid || c.cert_hash_ok == Some(false) || c.cert_hash_ok.is_none()),
        Err(_) => {}
    }
}

#[test]
fn fields_offline_sync_and_padding_invariants() {
    let mut rng = PyRandom::new(1);
    let value = fields::build_offline_sync_value(None, &mut rng).unwrap();
    assert_eq!(value.len(), 40);
    assert_eq!(&value[..4], &[0, 0, 0, 0]);

    let mut rng = PyRandom::new(11);
    for vlen in (0..200).step_by(7).chain([16, 88, 112, 21]) {
        let pad = fields::sample_semantic_pad_len(vlen, &mut rng);
        assert_eq!((vlen + pad) % 16, 0);
        assert!(pad >= 1);
        assert!(pad <= 16 + 16 * 11);
    }

    let mut rng = PyRandom::new(5);
    let mut any = false;
    for _ in 0..200 {
        for (total, vlen) in fields::sample_gap_decoys(&mut rng) {
            any = true;
            assert_eq!(total % 16, 0);
            assert!(total >= 16);
            assert!(vlen < total);
        }
    }
    assert!(any);

    let mut rng = PyRandom::new(2);
    let layout = fields::sample_default_layout("skd://k/p1/c1".len(), &mut rng);
    assert_eq!(layout.semantic_totals.len(), 19);
    for tag in tllv::ALL_SEMANTIC_TAGS {
        let total = layout.semantic_totals.get(&tag).unwrap();
        assert_eq!(total % 16, 0);
    }
    assert_eq!(layout.gaps_before.len(), 19);
}

#[test]
fn device_auth_block_and_macos_identity() {
    let bundle = fixture("cert_bundle.der");
    let mut os = rand::rngs::OsRng;
    let block = device_auth::encode_ext_device_auth_block(
        None,
        Some(&bundle),
        Some(&[0x11u8; 16]),
        Some(&[0x22u8; 32]),
        None,
        device_auth::EXT_DEVICE_AUTH_FLAGS,
        device_auth::EXT_DEVICE_AUTH_TYPE,
        device_auth::EXT_DEVICE_AUTH_VERSION,
        &mut os,
    )
    .unwrap();
    assert_eq!(block.len(), 88);
    let decoded = device_auth::decode_ext_device_auth_block(&block).unwrap();
    assert_eq!(decoded.version, 2);
    assert_eq!(decoded.body_len, 80);
    assert_eq!(decoded.nonce, [0x11u8; 16]);
    assert_eq!(decoded.flags, device_auth::EXT_DEVICE_AUTH_FLAGS);
    assert_eq!(decoded.auth_type, device_auth::EXT_DEVICE_AUTH_TYPE);
    assert_eq!(decoded.session_material_len, 32);
    assert_eq!(decoded.session_material, [0x22u8; 32]);
    assert_eq!(decoded.cert_sha1, container::cert_sha1(&bundle).unwrap());

    let id = device_auth::encode_macos_device_identity_from_uuid(
        "A1B2C3D4-E5F6-4789-ABCD-0123456789AB",
        1,
        0,
        0x001A_0703,
    )
    .unwrap();
    assert_eq!(id.len(), 36);
    let dec = device_auth::decode_macos_device_identity_value(&id).unwrap();
    assert_eq!(dec.version, 1);
    assert_eq!(dec.flags, 0);
    assert_eq!(dec.platform_uuid_str, "A1B2C3D4-E5F6-4789-ABCD-0123456789AB");
    assert_eq!(dec.reserved, (0, 0));
    assert_eq!(dec.os_version, 0x001A_0703);

    assert!(device_auth::decode_ext_device_auth_block(&block[..87]).is_err());
    assert!(device_auth::parse_uuid_string("not-a-uuid").is_err());
}

#[test]
fn generator_error_cases() {
    let bundle = fixture("cert_bundle.der");
    let req = SpcRequest::new(bundle.clone(), "");
    assert!(generator::generate(&req).is_err());

    let mut req = SpcRequest::new(Vec::new(), "skd://x");
    assert!(generator::generate(&req).is_err());

    req.cert_der = bundle.clone();
    req.seed = Some(1);
    req.spck = Some(vec![0u8; 15]);
    assert!(generator::generate(&req).is_err());

    let mut req = SpcRequest::new(bundle, "skd://x");
    req.seed = Some(1);
    req.r2 = Some(vec![0u8; 20]);
    assert!(generator::generate(&req).is_err());

    // Sanity: unused seed constants are distinct.
    assert_ne!(SEED_TLLV, SEED_EXT);
    assert_ne!(SEED_TLLV_OPTIONS, SEED_SPCK);
}
