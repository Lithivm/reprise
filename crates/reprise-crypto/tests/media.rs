use std::fs;
use std::path::PathBuf;

use reprise_crypto::aescrypto::aes128_cbc_encrypt_nopad;
use reprise_crypto::media::{
    decrypt_fragment, decrypt_segment, decrypt_subsamples, iter_boxes, parse_segment,
    parse_segment_fragments, parse_tenc, parse_tenc_entries, strip_protection, Tenc, TencLookup,
};

fn fixture(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests");
    path.push("fixtures");
    path.push(name);
    fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn encrypt_blocks(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
    let aligned = data.len() / 16 * 16;
    let mut out = Vec::new();
    if aligned > 0 {
        out.extend_from_slice(&aes128_cbc_encrypt_nopad(key, iv, &data[..aligned]).unwrap());
    }
    out.extend_from_slice(&data[aligned..]);
    out
}

fn key16() -> [u8; 16] {
    let mut key = [0u8; 16];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = i as u8;
    }
    key
}

fn iv(byte: u8) -> [u8; 16] {
    [byte; 16]
}

fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

#[test]
fn subsample_round_trip_and_bad_iv_rejected() {
    let key = key16();
    let iv = iv(0);
    let plain: Vec<u8> = (0..64u8).collect();
    let encrypted = encrypt_blocks(&key, &iv, &plain);
    assert_eq!(decrypt_subsamples(&encrypted, &iv, &key, &[], 0, 0).unwrap(), plain);

    let mut sample = b"AAAAA".to_vec();
    sample.extend_from_slice(&encrypt_blocks(&key, &iv, &(0..32u8).collect::<Vec<_>>()));
    let out = decrypt_subsamples(&sample, &iv, &key, &[(5, 32)], 0, 0).unwrap();
    let mut expected = b"AAAAA".to_vec();
    expected.extend_from_slice(&(0..32u8).collect::<Vec<_>>());
    assert_eq!(out, expected);

    assert!(decrypt_subsamples(&[b'x'; 16], b"123", &key, &[], 0, 0).is_err());
}

#[test]
fn cbcs_pattern_skips_clear_blocks() {
    let key = key16();
    let iv = iv(0);
    let protected: Vec<u8> = (0..16u8).collect();
    let mut region = encrypt_blocks(&key, &iv, &protected);
    region.extend_from_slice(&[b'Z'; 16]);
    let out = decrypt_subsamples(&region, &iv, &key, &[], 1, 1).unwrap();
    assert_eq!(&out[..16], &protected[..]);
    assert_eq!(&out[16..32], &[b'Z'; 16]);
}

#[test]
fn unpatterned_split_block_across_subsamples() {
    let key = key16();
    let iv = iv(7);
    let plain: Vec<u8> = (0..32u8).collect();
    let cipher = encrypt_blocks(&key, &iv, &plain);
    let out = decrypt_subsamples(&cipher, &iv, &key, &[(0, 8), (0, 24)], 0, 0).unwrap();
    assert_eq!(out, plain);

    let head = b"HEAD";
    let plain_enc: Vec<u8> = (0..48u8).collect();
    let cipher_enc = encrypt_blocks(&key, &iv, &plain_enc);
    let mut sample = head.to_vec();
    sample.extend_from_slice(&cipher_enc[..8]);
    sample.extend_from_slice(b"MID");
    sample.extend_from_slice(&cipher_enc[8..]);
    let out = decrypt_subsamples(&sample, &iv, &key, &[(4, 8), (3, 40)], 0, 0).unwrap();
    let mut expected = head.to_vec();
    expected.extend_from_slice(&plain_enc[..8]);
    expected.extend_from_slice(b"MID");
    expected.extend_from_slice(&plain_enc[8..]);
    assert_eq!(out, expected);

    let many: Vec<(u32, u32)> = vec![(0, 8); 8];
    let plain64: Vec<u8> = (0..64u8).collect();
    let cipher64 = encrypt_blocks(&key, &iv, &plain64);
    assert_eq!(decrypt_subsamples(&cipher64, &iv, &key, &many, 0, 0).unwrap(), plain64);
    assert_eq!(
        decrypt_subsamples(&cipher, &iv, &key, &[(0, 32)], 0, 0).unwrap(),
        plain
    );
}

#[test]
fn iter_boxes_parses_and_rejects_truncated() {
    let init = fixture("init.bin");
    let top = iter_boxes(&init, 0, init.len()).unwrap();
    let kinds: Vec<[u8; 4]> = top.iter().map(|b| b.kind).collect();
    assert_eq!(kinds.first(), Some(b"ftyp"));
    assert!(kinds.iter().any(|k| k == b"moov"));
    assert!(iter_boxes(&[0, 0, 0, 0x10, b'm', b'o', b'o', b'v'], 0, 8).is_err());
}

#[test]
fn tenc_parsing_from_init_segments() {
    let init = fixture("init.bin");
    let tenc = parse_tenc(&init).unwrap();
    assert!(tenc.is_protected);
    assert_eq!(tenc.version, 0);
    assert_eq!(tenc.iv_size, 16);
    let kid: Vec<u8> = (0..16u8).collect();
    assert_eq!(tenc.kid.to_vec(), kid);
    assert_eq!(tenc.crypt_byte_block, 0);
    assert_eq!(tenc.skip_byte_block, 0);
    assert!(tenc.constant_iv.is_empty());

    let entries = parse_tenc_entries(&init).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries.get(&1), Some(&tenc));

    let video = fixture("init_video.bin");
    let video_tenc = parse_tenc(&video).unwrap();
    assert_eq!(video_tenc.iv_size, 16);
    assert!(parse_tenc_entries(&video).unwrap().contains_key(&1));
}

#[test]
fn segment_fragments_and_decrypt_match_hiro() {
    let init = fixture("init.bin");
    let segment = fixture("segment.bin");
    let expected = fixture("segment_plain.bin");
    let entries = parse_tenc_entries(&init).unwrap();

    let fragments = parse_segment_fragments(&segment).unwrap();
    assert_eq!(fragments.len(), 1);
    let (moof, offset, mdat) = parse_segment(&segment).unwrap();
    assert_eq!(fragments[0].1, offset);
    assert_eq!(mdat.len(), 96);
    assert_eq!(&moof[4..8], b"moof");

    let plain = decrypt_segment(&segment, &key16(), TencLookup::ByIndex(&entries), None).unwrap();
    assert_eq!(plain, expected);
    let tail = &plain[plain.len() - 96..];
    let mut samples = Vec::new();
    samples.extend((0..64).map(|i| (i * 7) as u8));
    samples.extend((0..32).map(|i| (i * 11) as u8));
    assert_eq!(tail, samples.as_slice());

    let wrong = decrypt_segment(&segment, &[0u8; 16], TencLookup::ByIndex(&entries), None).unwrap();
    assert_ne!(&wrong[wrong.len() - 96..], samples.as_slice());

    let single = parse_tenc(&init).unwrap();
    let plain_single =
        decrypt_fragment(&moof, &mdat, &key16(), TencLookup::Single(&single), None).unwrap();
    assert_eq!(plain_single, samples);
}

#[test]
fn strip_protection_matches_hiro() {
    for (source, stripped_name, codec) in [
        ("init.bin", "init_stripped.bin", b"mp4a".as_slice()),
        ("init_video.bin", "init_video_stripped.bin", b"avc1".as_slice()),
    ] {
        let init = fixture(source);
        let stripped = strip_protection(&init).unwrap();
        assert_eq!(stripped, fixture(stripped_name));
        assert!(!stripped.windows(4).any(|w| w == b"sinf"));
        assert!(!stripped.windows(4).any(|w| w == b"enca"));
        assert!(!stripped.windows(4).any(|w| w == b"encv"));
        assert!(!stripped.windows(4).any(|w| w == b"tenc"));
        assert!(stripped.windows(4).any(|w| w == codec));
        assert!(parse_tenc(&stripped).is_err());
    }
}

fn fragment_tenc(iv_size: u8, crypt: u8, skip: u8, constant_iv: Vec<u8>) -> Tenc {
    Tenc {
        version: 0,
        is_protected: true,
        iv_size,
        kid: [0u8; 16],
        crypt_byte_block: crypt,
        skip_byte_block: skip,
        constant_iv,
    }
}

#[test]
fn decrypt_fragment_cases_match_hiro() {
    let cases: [(&str, Tenc); 5] = [
        ("pattern_ivs", fragment_tenc(16, 1, 1, vec![])),
        ("subsample_cbcs", fragment_tenc(16, 1, 1, vec![])),
        ("constant_iv", fragment_tenc(0, 0, 0, (0..16u8).collect())),
        ("unpatterned_split", fragment_tenc(16, 0, 0, vec![])),
        ("mixed_subsample", fragment_tenc(16, 1, 1, vec![])),
    ];
    for (name, tenc) in cases {
        let moof = fixture(&format!("frag_{name}_moof.bin"));
        let mdat = fixture(&format!("frag_{name}_mdat.bin"));
        let expected = fixture(&format!("frag_{name}_expected.bin"));
        let out = decrypt_fragment(&moof, &mdat, &key16(), TencLookup::Single(&tenc), None)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(out, expected, "case {name}");
    }
}

#[test]
fn decrypt_fragment_rejects_missing_sizes_and_missing_traf() {
    let flagless = boxed(b"trun", &[0, 0, 0, 0, 0, 0, 0, 1]);
    let moof = boxed(b"moof", &boxed(b"traf", &flagless));
    let tenc = fragment_tenc(16, 0, 0, vec![]);
    assert!(decrypt_fragment(&moof, &[0u8; 16], &key16(), TencLookup::Single(&tenc), None).is_err());

    let empty_moof = boxed(b"moof", &boxed(b"free", &[]));
    assert!(decrypt_fragment(&empty_moof, &[], &key16(), TencLookup::Single(&tenc), None).is_err());
}

#[test]
fn parse_tenc_constant_iv_box() {
    let mut payload = vec![0u8; 24];
    payload[6] = 1;
    payload[7] = 0;
    payload[8..24].copy_from_slice(&(1..17u8).collect::<Vec<_>>());
    payload.push(16);
    payload.extend(0..16u8);
    payload[0] = 0;
    let tenc_box = boxed(b"tenc", &payload);
    let schi = boxed(b"schi", &tenc_box);
    let sinf = boxed(b"sinf", &schi);
    let mut entry_payload = vec![0u8; 8];
    entry_payload.extend_from_slice(&sinf);
    let entry = boxed(b"enca", &entry_payload);
    let stsd_payload = [vec![0u8; 4], 1u32.to_be_bytes().to_vec(), entry].concat();
    let stsd = boxed(b"stsd", &stsd_payload);
    let moov = boxed(
        b"moov",
        &boxed(
            b"trak",
            &boxed(
                b"mdia",
                &boxed(
                    b"minf",
                    &boxed(b"stbl", &stsd),
                ),
            ),
        ),
    );
    let tenc = parse_tenc(&moov).unwrap();
    assert_eq!(tenc.iv_size, 0);
    assert!(tenc.is_protected);
    assert_eq!(tenc.kid.to_vec(), (1..17u8).collect::<Vec<_>>());
    assert_eq!(tenc.constant_iv, (0..16u8).collect::<Vec<_>>());
}
