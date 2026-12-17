//! Cross-language vector tests: fixtures were generated from kotone (MIT) by scripts/gen_fixtures.py.

use std::path::PathBuf;

use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use reprise_crypto::aescrypto::aes128_ecb_encrypt_block;
use reprise_crypto::ckc;
use reprise_crypto::container::{self, ParseSpcOptions};
use reprise_crypto::movieid;
use reprise_crypto::session_key::{self, SessionKeyParts};
use reprise_crypto::tllv;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    let path = fixture_path(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn fixture_text(name: &str) -> String {
    String::from_utf8(fixture(name)).expect("fixture is utf-8")
}

fn hex(s: &str) -> Vec<u8> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(cleaned.len() % 2 == 0, "odd hex length");
    (0..cleaned.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).expect("hex"))
        .collect()
}

fn range_bytes(start: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| start.wrapping_add(i as u8)).collect()
}

fn arr<const N: usize>(data: &[u8]) -> [u8; N] {
    data.try_into()
        .unwrap_or_else(|_| panic!("expected {N} bytes, got {}", data.len()))
}

fn arr16(start: u8) -> [u8; 16] {
    arr(&range_bytes(start, 16))
}

struct FixedRng {
    fill: u8,
}

impl RngCore for FixedRng {
    fn next_u32(&mut self) -> u32 {
        u32::from_be_bytes([self.fill; 4])
    }
    fn next_u64(&mut self) -> u64 {
        u64::from_be_bytes([self.fill; 8])
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.fill(self.fill);
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand::Error> {
        dest.fill(self.fill);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// session_key
// ---------------------------------------------------------------------------

#[test]
fn session_key_dfunc_known_vectors() {
    let vectors = [
        ("00".repeat(21), "71ed32da851af7908977b2c5ec42dcd2"),
        ("ff".repeat(21), "641325568668b237d541f7c052d63904"),
        (
            "01".to_string() + &"00".repeat(20),
            "fabc6847941069fbc88738eb33f3ba12",
        ),
        (
            "40".to_string() + &"00".repeat(20),
            "a4cee8f3e1629e4fa896647d2cc9b2a3",
        ),
    ];
    for (r2_hex, expected_hex) in vectors {
        let r2 = hex(&r2_hex);
        let got = session_key::dfunc(&r2).unwrap();
        assert_eq!(hex(expected_hex), got.to_vec(), "D(R2) mismatch for {r2_hex}");
    }
}

#[test]
fn session_key_aes_fips197_vector() {
    let key = arr16(0x00);
    let mut key = key;
    for (i, b) in key.iter_mut().enumerate() {
        *b = i as u8;
    }
    let mut block = [0u8; 16];
    for (i, b) in block.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(0x11);
    }
    let out = aes128_ecb_encrypt_block(&key, &block);
    assert_eq!(
        out.to_vec(),
        hex("69c4e0d86a7b0430d8cdb78070b4c55a"),
        "FIPS-197 AES-128 vector"
    );
}

#[test]
fn session_key_hu_derivation() {
    // sha1("0123456789ABCDEF")
    let hu = session_key::derive_hu_from_config(Some("0123456789abcdef"));
    let expected: [u8; 20] = sha1_of(b"0123456789ABCDEF");
    assert_eq!(hu, expected);
    assert_eq!(session_key::derive_hu_from_config(None), expected);
}

fn sha1_of(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    Sha1::digest(data).into()
}

#[test]
fn session_key_r1_matches_kotone_fixture() {
    let r2 = range_bytes(0, 21);
    let parts = SessionKeyParts {
        sk: Some(arr(&range_bytes(0, 16))),
        hu: Some(arr(&range_bytes(16, 20))),
        r1: Some(arr(&range_bytes(36, 44))),
        iv: Some(arr(&range_bytes(0, 16))),
        integrity: Some(arr(&range_bytes(16, 16))),
    };
    let mut rng = StdRng::seed_from_u64(1);
    let (blob, integrity) = session_key::build_session_key_r1(&r2, parts, &mut rng).unwrap();
    assert_eq!(blob.to_vec(), fixture("session_key_r1_expected.bin"));
    assert_eq!(integrity.to_vec(), fixture("session_key_r1_integrity_expected.bin"));

    let check = session_key::verify_session_key_r1(&r2, &blob, &integrity).unwrap();
    assert!(check.valid);
    assert_eq!(check.sk, arr(&range_bytes(0, 16)));
    assert_eq!(check.hu, arr(&range_bytes(16, 20)));
    assert_eq!(check.r1, arr(&range_bytes(36, 44)));
    assert_eq!(check.integrity_decrypted, arr(&range_bytes(16, 16)));

    let mut bad = integrity;
    bad[0] ^= 0xFF;
    let check_bad = session_key::verify_session_key_r1(&r2, &blob, &bad).unwrap();
    assert!(!check_bad.valid);
}

// ---------------------------------------------------------------------------
// movieid
// ---------------------------------------------------------------------------

fn movieid_fixture(seed: u32) -> (u64, usize, u32, u32, u32) {
    let text = fixture_text(&format!("movieid_seed_{seed}.txt"));
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 5, "movieid fixture format");
    let movie_id = u64::from_str_radix(lines[0].trim_start_matches("0x"), 16).unwrap();
    (
        movie_id,
        lines[1].parse().unwrap(),
        lines[2].parse().unwrap(),
        lines[3].parse().unwrap(),
        lines[4].parse().unwrap(),
    )
}

#[test]
fn movieid_mt_init_matches_reference() {
    let st = movieid::mt_init_state(5489);
    assert_eq!(st.len(), 624);
    assert_eq!(st[0], 5489);
    let expected_1 = 1812433253u32
        .wrapping_mul(5489 ^ (5489 >> 30))
        .wrapping_add(1);
    assert_eq!(st[1], expected_1);
}

#[test]
fn movieid_matches_kotone_vectors() {
    for seed in [12345u32, 7u32] {
        let (expected_id, expected_mti, expected_twists, expected_words, expected_rejected) =
            movieid_fixture(seed);
        let mut generator = movieid::MovieIdGenerator::from_seed(seed);
        let trace = generator.next_movie_id_with_trace();
        assert_eq!(trace.movie_id, expected_id, "movie_id for seed {seed}");
        assert_eq!(trace.mti_after, expected_mti, "mti for seed {seed}");
        assert_eq!(trace.twists, expected_twists, "twists for seed {seed}");
        assert_eq!(trace.words, expected_words, "words for seed {seed}");
        assert_eq!(
            trace.rejected_zero_bytes, expected_rejected,
            "rejected for seed {seed}"
        );
        assert_eq!(trace.twists, trace.words);
        assert!(trace.mti_after < 624);
        assert!(movieid::is_valid_movie_id(trace.movie_id));
        assert!(!trace.movie_id.to_be_bytes().contains(&0));
        assert_eq!(generator.mti(), trace.mti_after);
    }
}

#[test]
fn movieid_deterministic_and_distinct() {
    assert_eq!(movieid::generate_movie_id(12345), movieid::generate_movie_id(12345));
    assert_ne!(movieid::generate_movie_id(1), movieid::generate_movie_id(2));
    assert!(!movieid::is_valid_movie_id(0));
    assert!(!movieid::is_valid_movie_id(0x0100_0000_0000_0000));
}

// ---------------------------------------------------------------------------
// container (SPC v2 / v3)
// ---------------------------------------------------------------------------

fn leaf_key() -> rsa::RsaPrivateKey {
    let der = fixture("leaf_key_pkcs8.der");
    container::private_key_from_pkcs8_der(&der).unwrap()
}

#[test]
fn container_selects_rsa2048_leaf() {
    let bundle = fixture("cert_bundle.der");
    let leaf = container::select_leaf_cert(&bundle).unwrap();
    assert_eq!(leaf.key_size, 2048);
    assert_eq!(leaf.index, 1);
    let entries = container::split_der_certs(&bundle).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].0, leaf.offset);
}

#[test]
fn spc_v2_parses_kotone_fixture() {
    let bundle = fixture("cert_bundle.der");
    let spc = fixture("spc_v2_expected.bin");
    let spck = hex("00112233445566778899aabbccddeeff");
    let iv = hex("f0e0d0c0b0a090807060504030201000");
    let expected_tllv: Vec<u8> = (0..3u8).flat_map(|_| 0..16u8).collect();

    let private_key = leaf_key();
    let parsed = container::parse_spc(
        &spc,
        ParseSpcOptions {
            expected_cert_der: Some(&bundle),
            spck: Some(arr(&spck)),
            private_key: Some(&private_key),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(parsed.valid, "checks: {:?}", parsed.checks);
    assert_eq!(parsed.total_len, 304 + 48);
    assert_eq!(parsed.version, 2);
    assert_eq!(parsed.reserved, 0);
    assert_eq!(parsed.payload_len, 48);
    assert_eq!(parsed.data_iv.to_vec(), iv);
    assert_eq!(parsed.unwrapped_spck.as_deref(), Some(spck.as_slice()));
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(expected_tllv.as_slice()));
    assert_eq!(parsed.checks.get("cert_hash_match"), Some(&true));
    assert_eq!(parsed.checks.get("oaep_spck_match"), Some(&true));
    assert_eq!(parsed.checks.get("size_conservation"), Some(&true));

    let parsed_no_key = container::parse_spc(&spc, ParseSpcOptions::default()).unwrap();
    assert_eq!(parsed_no_key.checks.get("size_conservation"), Some(&true));
    assert_eq!(parsed_no_key.payload_len % 16, 0);
    assert_eq!(parsed_no_key.plaintext_tllv, None);
}

#[test]
fn spc_v2_tampered_wrapped_key_is_rejected() {
    let spc = fixture("spc_v2_expected.bin");
    let mut tampered = spc.clone();
    tampered[0x20] ^= 0x01;
    let private_key = leaf_key();
    let result = container::parse_spc(
        &tampered,
        ParseSpcOptions {
            private_key: Some(&private_key),
            ..Default::default()
        },
    );
    assert!(result.is_err(), "tampered wrappedKey must fail OAEP unwrap");
}

#[test]
fn spc_v2_build_roundtrip_and_rejects_unaligned() {
    let bundle = fixture("cert_bundle.der");
    let tllv48: Vec<u8> = (0..3u8).flat_map(|_| 0..16u8).collect();
    let spck = hex("00112233445566778899aabbccddeeff");
    let iv = hex("f0e0d0c0b0a090807060504030201000");
    let mut rng = StdRng::seed_from_u64(42);
    let spc = container::build_spc(
        &tllv48,
        &bundle,
        Some(arr(&spck)),
        Some(arr(&iv)),
        &mut rng,
    )
    .unwrap();
    assert_eq!(spc.len(), 304 + 48);

    let private_key = leaf_key();
    let parsed = container::parse_spc(
        &spc,
        ParseSpcOptions {
            expected_cert_der: Some(&bundle),
            private_key: Some(&private_key),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(parsed.valid, "checks: {:?}", parsed.checks);
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(tllv48.as_slice()));
    assert_eq!(parsed.unwrapped_spck.as_deref(), Some(spck.as_slice()));
    assert_eq!(parsed.data_iv.to_vec(), iv);

    let unaligned = vec![0u8; 15];
    let result = container::build_spc(&unaligned, &bundle, None, None, &mut rng);
    assert!(result.is_err());
}

#[test]
fn spc_v3_parses_kotone_fixture_with_master_key_or_private_key() {
    let bundle = fixture("cert_bundle.der");
    let spc = fixture("spc_v3_expected.bin");
    let master_key = arr(&hex("00112233445566778899aabbccddeeff"));
    let expected_tllv: Vec<u8> = (0..3u8).flat_map(|_| 0..16u8).collect();

    let parsed = container::parse_spc_v3_container(
        &spc,
        Some(&bundle),
        Some(master_key),
        None,
    )
    .unwrap();
    assert!(parsed.valid, "checks: {:?}", parsed.checks);
    assert_eq!(parsed.version, 3);
    assert_eq!(parsed.master_key, Some(master_key));
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(expected_tllv.as_slice()));
    assert_eq!(parsed.checks.get("cmac_valid"), Some(&true));
    assert_eq!(parsed.checks.get("cert_hash_matches"), Some(&true));

    let private_key = leaf_key();
    let parsed_with_key =
        container::parse_spc_v3_container(&spc, Some(&bundle), None, Some(&private_key)).unwrap();
    assert!(parsed_with_key.valid, "checks: {:?}", parsed_with_key.checks);
    assert_eq!(parsed_with_key.master_key, Some(master_key));
    assert_eq!(parsed_with_key.plaintext_tllv, parsed.plaintext_tllv);
}

#[test]
fn spc_v3_build_roundtrip_and_cmac_tamper() {
    let bundle = fixture("cert_bundle.der");
    let master_key = arr(&hex("00112233445566778899aabbccddeeff"));
    let tllv48: Vec<u8> = (0..3u8).flat_map(|_| 0..16u8).collect();
    let mut rng = StdRng::seed_from_u64(99);
    let (spc, mk, enc_iv) =
        container::build_spc_v3_container(&tllv48, &bundle, Some(master_key), None, &mut rng)
            .unwrap();
    assert_eq!(mk, master_key);
    assert_eq!(spc.len(), 328 + tllv48.len() + 16);

    let parsed =
        container::parse_spc_v3_container(&spc, Some(&bundle), Some(mk), None).unwrap();
    assert!(parsed.valid, "checks: {:?}", parsed.checks);
    assert_eq!(parsed.data_iv, Some(enc_iv));
    assert_eq!(parsed.plaintext_tllv.as_deref(), Some(tllv48.as_slice()));

    let mut tampered = spc.clone();
    *tampered.last_mut().unwrap() ^= 0x01;
    let parsed_bad =
        container::parse_spc_v3_container(&tampered, Some(&bundle), Some(mk), None).unwrap();
    assert_eq!(parsed_bad.checks.get("cmac_valid"), Some(&false));
    assert!(!parsed_bad.valid);
    assert_eq!(parsed_bad.plaintext_tllv, None);
}

// ---------------------------------------------------------------------------
// ckc
// ---------------------------------------------------------------------------

#[test]
fn ckc_v1_fixture_unwraps_to_content_key() {
    let blob = fixture("ckc_v1_expected.bin");
    let r1 = range_bytes(0, 44);
    let seed = range_bytes(0, 16);
    let sk = arr(&range_bytes(16, 16));
    let expected_key = arr(&range_bytes(32, 16));
    let expected_iv = arr(&range_bytes(48, 16));

    let msg = ckc::parse_ckc(&blob).unwrap();
    assert_eq!(msg.version, 1);
    assert_eq!(msg.payload_len(), 112);

    let key = ckc::unwrap_ckc(&msg, &r1, &seed, &sk).unwrap();
    assert_eq!(key.key, expected_key);
    assert_eq!(key.iv, expected_iv);
    assert_eq!(key.r1, r1);
    assert_eq!(key.slabs.len(), 2);
    assert_eq!(key.slabs[0].tag, ckc::TAG_R1);
    assert_eq!(key.slabs[0].value, r1);
    assert_eq!(key.slabs[1].tag, ckc::TAG_ENCRYPTED_CK);

    let wrong_r1 = vec![0u8; 44];
    assert!(ckc::unwrap_ckc(&msg, &wrong_r1, &seed, &sk).is_err());
    assert!(ckc::parse_ckc(&blob[..blob.len() - 1]).is_err());
}

#[test]
fn ckc_extended_fixture_parses_metadata_and_rejects_as_v1() {
    let blob = fixture("ckc_ext_expected.bin");
    let r1 = range_bytes(0, 44);
    let seed = range_bytes(0, 16);
    let expected_iv = hex("3ae4f55995491e7afed41100600534a6");

    let msg = ckc::parse_ckc(&blob).unwrap();
    assert_eq!(msg.reserved, 0x00003611);
    let (ext, meta, slabs) = ckc::unwrap_ckc_extended(&msg, &r1, &seed).unwrap();
    assert_eq!(ext.primary_len, 0x20);
    assert_eq!(ext.extended_len, 0x1C0);
    assert_eq!(ext.content_iv.to_vec(), expected_iv);
    assert_eq!(ext.wrapped_key.to_vec(), range_bytes(0, 16));
    assert_eq!(ext.header_version, 1);
    assert_eq!(ext.header_magic, 0xEEAF_6EA4);
    assert_eq!(ext.extended_blob.len(), 448);
    assert_eq!(meta.key_format_tag, Some(ckc::TAG_EXTENDED_CK));
    assert_eq!(
        meta.session_key_version.as_ref().map(|v| v.kind()),
        Some("generic".to_owned())
    );
    assert_eq!(meta.hdcp_level.as_deref(), Some("none"));
    assert_eq!(meta.security_level_required.as_deref(), Some("baseline"));
    assert_eq!(slabs.len(), 5);

    let sk = arr(&range_bytes(16, 16));
    let err = ckc::unwrap_ckc(&msg, &r1, &seed, &sk).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("0x657f8b8da628ef83"), "{text}");
    assert!(text.contains("type-0") || text.contains("none"), "{text}");
}

#[test]
fn ckc_helpers_validate_inputs() {
    let generic = struct_pack_sk(ckc::SESSION_KEY_GENERIC);
    let vid = ckc::parse_session_key_version(&generic).unwrap();
    assert_eq!(vid.kind(), "generic");
    let video = ckc::parse_session_key_version(&struct_pack_sk(ckc::SESSION_KEY_VIDEO)).unwrap();
    assert_eq!(video.kind(), "video");
    assert!(ckc::parse_session_key_version(b"short").is_err());

    assert!(ckc::parse_extended_ck(&vec![0u8; 16]).is_err());
    let mut bad_primary = struct_pack_primary(0x10, 0x1C0);
    bad_primary.extend_from_slice(&vec![0u8; 512]);
    assert!(ckc::parse_extended_ck(&bad_primary).is_err());
    let mut short = struct_pack_primary(0x20, 0x1C0);
    short.extend_from_slice(&vec![0u8; 100]);
    assert!(ckc::parse_extended_ck(&short).is_err());
}

fn struct_pack_sk(value: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
    out
}

fn struct_pack_primary(primary_len: u32, extended_len: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&primary_len.to_be_bytes());
    out.extend_from_slice(&extended_len.to_be_bytes());
    out
}

// ---------------------------------------------------------------------------
// tllv
// ---------------------------------------------------------------------------

#[test]
fn tllv_parses_kotone_stream_fixture() {
    let data = fixture("tllv_stream_seed123.bin");
    let blocks = tllv::parse_tllv_stream(&data).unwrap();
    let semantic: Vec<&tllv::TllvBlock> = blocks.iter().filter(|b| b.is_semantic()).collect();
    assert_eq!(semantic.len(), 19);
    let tags: Vec<u64> = semantic.iter().map(|b| b.tag).collect();
    assert_eq!(tags, tllv::ALL_SEMANTIC_TAGS.to_vec());

    let mut off = 0usize;
    for block in &blocks {
        assert_eq!(block.offset, off);
        assert_eq!(block.total % 16, 0);
        assert!(block.vlen <= block.total);
        assert_eq!(block.total, block.vlen + block.pad.len() as u32);
        off += 16 + block.total as usize;
    }
    assert_eq!(off, data.len());

    let by_tag = |tag: u64| {
        blocks
            .iter()
            .find(|b| b.is_semantic() && b.tag == tag)
            .unwrap_or_else(|| panic!("missing tag 0x{tag:016x}"))
    };
    let asset = by_tag(tllv::TAG_ASSET_ID);
    assert_eq!(asset.value, b"skd://example.invalid/p42/c7");
    let playback = by_tag(tllv::TAG_MEDIA_PLAYBACK_STATE);
    let now = u32::from_be_bytes(playback.value[0..4].try_into().unwrap());
    let state = u32::from_be_bytes(playback.value[4..8].try_into().unwrap());
    let movie = u64::from_be_bytes(playback.value[8..16].try_into().unwrap());
    assert_eq!(now, 1_700_000_000);
    assert_eq!(state, tllv::CONST_PLAYBACK_STATE_READY_TO_START);
    assert_eq!(movie, 0x1122_3344_5566_7788);
    assert_eq!(by_tag(tllv::TAG_EXT_DEVICE_AUTH_BLOCK).value.len(), 88);
    let rr = by_tag(tllv::TAG_RETURN_REQUEST);
    assert!(rr.value.len() >= 24);
    assert_eq!((rr.value.len() - 24) % 8, 0);
    assert!(rr.value.len() - 24 >= 5 * 8, "at least 5 decoys before/at ReturnRequest");
}

#[test]
fn tllv_pack_parse_roundtrip() {
    let mut rng = FixedRng { fill: 0xAA };
    let value = b"hello";
    let block = tllv::pack_tllv_block(tllv::TAG_ASSET_ID, value, 32, &mut rng).unwrap();
    assert_eq!(block.len(), 16 + 32);
    let parsed = tllv::parse_tllv_stream(&block).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].tag, tllv::TAG_ASSET_ID);
    assert_eq!(parsed[0].value, value);
    assert_eq!(parsed[0].vlen, 5);
    assert_eq!(parsed[0].total, 32);
    assert_eq!(parsed[0].pad, vec![0xAA; 27]);

    let min_block = tllv::pack_tllv_block_min(tllv::TAG_R2, b"abcd", &mut rng, 50).unwrap();
    let parsed_min = tllv::parse_tllv_stream(&min_block).unwrap();
    assert_eq!(parsed_min[0].total, 64);
    assert_eq!(parsed_min[0].value, b"abcd");

    assert!(tllv::pack_tllv_block(tllv::TAG_R2, value, 33, &mut rng).is_err());
    assert!(tllv::pack_tllv_block(tllv::TAG_R2, &[0u8; 32], 16, &mut rng).is_err());
}

#[test]
fn tllv_stream_builder_is_deterministic_and_structured() {
    let build = |rng: &mut FixedRng| {
        tllv::build_tllv_stream(
            "skd://k",
            1,
            2,
            3,
            rng,
            &tllv::TllvStreamOptions::default(),
        )
        .unwrap()
    };
    let a = build(&mut FixedRng { fill: 0x5A });
    let b = build(&mut FixedRng { fill: 0x5A });
    assert_eq!(a, b);
    let blocks = tllv::parse_tllv_stream(&a).unwrap();
    let semantic: Vec<&tllv::TllvBlock> = blocks.iter().filter(|b| b.is_semantic()).collect();
    assert_eq!(semantic.len(), 19);
    assert_eq!(
        semantic.iter().map(|b| b.tag).collect::<Vec<_>>(),
        tllv::ALL_SEMANTIC_TAGS.to_vec()
    );

    let seg1 = tllv::build_tllv_stream(
        "skd://k",
        1,
        2,
        3,
        &mut FixedRng { fill: 0x5A },
        &tllv::TllvStreamOptions {
            include_segment2: false,
            ..Default::default()
        },
    )
    .unwrap();
    let blocks1 = tllv::parse_tllv_stream(&seg1).unwrap();
    let semantic1: Vec<u64> = blocks1
        .iter()
        .filter(|b| b.is_semantic())
        .map(|b| b.tag)
        .collect();
    assert_eq!(semantic1, tllv::SEGMENT1_TAGS.to_vec());

    let fixed = tllv::build_tllv_stream(
        "skd://fixed",
        9,
        0x0102_0304_0506_0708,
        123,
        &mut FixedRng { fill: 0x11 },
        &tllv::TllvStreamOptions {
            r2: Some([0x22; 21]),
            session_key_r1: Some([0x33; 112]),
            session_key_r1_integrity: Some([0x44; 16]),
            ext_device_auth_body: Some([0x55; 80]),
            playback_state: tllv::CONST_PLAYBACK_STATE_UNREGISTERED,
            ..Default::default()
        },
    )
    .unwrap();
    let fixed_blocks = tllv::parse_tllv_stream(&fixed).unwrap();
    let get = |tag: u64| {
        fixed_blocks
            .iter()
            .find(|b| b.is_semantic() && b.tag == tag)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(get(tllv::TAG_R2), vec![0x22; 21]);
    assert_eq!(get(tllv::TAG_SESSION_KEY_R1), vec![0x33; 112]);
    assert_eq!(get(tllv::TAG_SESSION_KEY_R1_INTEGRITY), vec![0x44; 16]);
    assert_eq!(
        get(tllv::TAG_EXT_DEVICE_AUTH_BLOCK)[8..],
        vec![0x55; 80][..]
    );
    let playback = get(tllv::TAG_MEDIA_PLAYBACK_STATE);
    assert_eq!(u32::from_be_bytes(playback[0..4].try_into().unwrap()), 123);
    assert_eq!(
        u32::from_be_bytes(playback[4..8].try_into().unwrap()),
        tllv::CONST_PLAYBACK_STATE_UNREGISTERED
    );
    assert_eq!(
        u64::from_be_bytes(playback[8..16].try_into().unwrap()),
        0x0102_0304_0506_0708
    );
    assert_eq!(get(tllv::TAG_ASSET_ID), b"skd://fixed");
}
