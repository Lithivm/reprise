use reprise_crypto::classic_seed::{
    account_material_bound, clear_account_material, derive_seed_for_account_fields,
    derive_seed_for_sinf2, parse_sinf2_metadata, resolve_seed_for_sinf2, set_account_material,
    validate_account_fields, validate_account_material, validate_sids_framing, ClassicSeedContext,
};

fn from_hex(text: &str) -> Vec<u8> {
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    (0..cleaned.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).unwrap())
        .collect()
}

const SIDS_1: &str = "000a00020511223344e1d001cb581ebc46cb96706b0a3998d1fa0715012aefe3e08fb7d39356539e2c862b612d472dce68a662c1697bdac31515a8a36781260d085cb7cf8dfb9b565153f54270be00af01e99def7ad75be44bc06039abcf4a92c7b8a287f96a5395e11e909473b87786dbdc269a103e8730b5c3141c12761d94c0c6cd29973f5f87b10648c4b10dc161f5df6c56520278e2f791b7ea0ca53a3777df50a36db5bb50e4a664b9fd80a27bf4ac319ed580f9f62c859c3acefd54620aa50cad55d93d8136243afb991f687c274036d96a49fcda2fcf2be86b9ef6958d8d8ca766ff9b3c5099143257c8aaeb5549d3a49cad9f20583b2e2c23d314741e37c28aab21c470b5602f712fac25c2c100eff61dab095e93ef4ca57b452805bbd28ea7d73c4f020dcc5ca4e57cb1497d9cddde75a2077abebdaef55e9032cf7718315cf627b9ef26e8dcfeebf05fac67e172b365344052335307cc6578a99fb71c01ac143425bf7bed07b00492c92adfe77e85db8e82ef32e1fb170397a8369891e088c33f4a04cab635ee6333a1d43045dabf29fc59c3136dc89d339451d7bac0a9a118e56a5ae1c38fee58ebbfd593e5e31d6fd01ded33e2fafbfc43457ac2af4083b325b7b89dc0012639e760af847a181294e87cceb084c09a69ec0b0fc347a400a7e701b8d5bfba88777a6a96b54b81341c189b7afdc5eae0cbc556f778c7c9fec428cd411a51ea411b7bd05e9f2687c980d0e6f948cba511af129a653da14dabddf275f5101d79879d1f57f9629ad8ff8f7be3566cac01af8f56ace960e5a5b995ffff796b10efa2b8f55af84df558074c7fadc965fbe89d9261";
const X16: &str = "627990a7bed5ec031a31485f768da4bb";
const SEED: &str = "84dc012d7c9e925031e1aa9305b47878a1f0d7f942053516e10fd495cb07316541f4a23901e19fd17f4f3f99593c372128771003aff595fb754b5aa98f59d251163e3e15b2ded6c86705b238b871970bf09717a41a2608d894411f9bb5bc320306905a53b9520044affc043cc08a55e7661e4528be29b71b774d8e83e616aaf2ce43b6c495bef352af498de86469b91fa0bfe8c374dfb13503f5558e2c6b0a07c336ab48472e160832c5844747a96496be21fa41cd2a8d19a504c638ecbab0d1a3080b88fbccbb1eb88ac6353e2b04016aeef99713e1fa8d8195eb9b6a72c4e990ae5df9308593bc73a75d97a0459c69e0bd844dc9f5e17e0a2368b74180fac82352477275763eb125e4c5346b5867a6b99c0cf9e0a164647cbb3d3d78e138364f980c390525adaf91b1c5e3c3f0e5258427dc038bd5a54b8dbbbe91c3c12e51ce7aee15ee8e969027c57278e041970bf0b3d7a49e4688b894c11f9bd55cb24306bc1a537dd200046ffc04fc40ca55ef66d6c5280229b71bf74d8e036696aaba";
const SINF2: &str = "000000000000000000000000000000000482015c0000002500000000010203040000000000000000000000000000000000000000000000000000000000000000617663310205112233445500000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";
const PKCS7_BLOB: &str = "000001f65555494400000000000000000000000000000000308201da06092a864886f70d010702a08201cb308201c7020101308201c006092a864886f70d010701a08201b1048201ad318201a9303d0201010201010435303302046d70346102050a0b0c0d0e0c1075736572406578616d706c652e636f6d31000410000102030405060708090a0b0c0d0e0f3082016602010a0201010482015c000000240000000005000006000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000";

#[test]
fn parse_sinf2_metadata_fallback_and_pkcs7() {
    let sinf2 = from_hex(SINF2);
    let (meta10, meta18) = parse_sinf2_metadata(&sinf2).unwrap();
    assert_eq!(meta10, 0x3a2623bb4cd12875);
    assert_eq!(meta18, 0x3a2623aa6fe06f24);

    let pkcs7 = from_hex(PKCS7_BLOB);
    let (meta10, meta18) = parse_sinf2_metadata(&pkcs7).unwrap();
    assert_eq!(meta10, 0x3a2623bb48d32b77);
    assert_eq!(meta18, 0x3a2623b146df267f);

    assert_eq!(
        parse_sinf2_metadata(b"nope").unwrap_err().to_string(),
        "sinf2 does not contain the 04 82 01 5c block"
    );
    let mut short = vec![0x04, 0x82, 0x01, 0x5c];
    short.extend_from_slice(&[0u8; 20]);
    assert!(parse_sinf2_metadata(&short)
        .unwrap_err()
        .to_string()
        .contains("found 0 distinct values"));

    // Ambiguous fallback user ids are rejected.
    let mut duplicate = sinf2.clone();
    duplicate.extend_from_slice(b"mp4a\x02\x05\x0a\x0b\x0c\x0d\x0e");
    let error = parse_sinf2_metadata(&duplicate).unwrap_err().to_string();
    assert!(error.contains("sinf2 must carry one track metadata user id integer, found 2 distinct values"));
}

#[test]
fn validation_rules() {
    let sids = from_hex(SIDS_1);
    assert_eq!(validate_sids_framing(&sids).unwrap(), sids);
    assert_eq!(
        validate_sids_framing(b"invalid-sids").unwrap_err().to_string(),
        "invalid sids length"
    );
    let mut bad_format = sids.clone();
    bad_format[0] = 1;
    assert_eq!(
        validate_sids_framing(&bad_format).unwrap_err().to_string(),
        "unsupported sids format; expected 0x000a0002"
    );
    let material = validate_account_material(&sids, "0123456789abcdef", &[7u8; 60]).unwrap();
    assert_eq!(material.0, sids);
    assert_eq!(material.1, "0123456789abcdef");
    assert_eq!(material.2.len(), 60);
    assert_eq!(
        validate_account_material(&sids, "x", &[0u8; 59])
            .unwrap_err()
            .to_string(),
        "mid60 must be 60 bytes, got 59"
    );

    let fields = validate_account_fields(&[1u8; 16], &[2u8; 384], &[3u8; 60]).unwrap();
    assert_eq!(fields.0, vec![1u8; 16]);
    assert_eq!(fields.1, vec![2u8; 384]);
    assert_eq!(fields.2, vec![3u8; 60]);
    assert_eq!(
        validate_account_fields(&[1u8; 15], &[2u8; 384], &[3u8; 60])
            .unwrap_err()
            .to_string(),
        "x16 must be 16 bytes, got 15"
    );
    assert_eq!(
        validate_account_fields(&[1u8; 16], &[2u8; 383], &[3u8; 60])
            .unwrap_err()
            .to_string(),
        "context384 must be 384 bytes, got 383"
    );
    assert_eq!(
        validate_account_fields(&[1u8; 16], &[2u8; 384], &[3u8; 59])
            .unwrap_err()
            .to_string(),
        "mid60 must be 60 bytes, got 59"
    );
}

#[test]
fn derive_seed_for_account_fields_and_sinf2_matches_reference() {
    let sids = from_hex(SIDS_1);
    let sinf2 = from_hex(SINF2);
    let x16 = from_hex(X16);
    let mid: Vec<u8> = (0u8..60).collect();
    let expected = from_hex(SEED);
    assert_eq!(expected.len(), 384);

    // The context bytes were generated by the same synthetic sids snapshot;
    // derive them again through classic_sids to avoid duplicating the 384-byte blob.
    let (_x16_derived, context) =
        reprise_crypto::classic_sids::derive_account_fields(&sids, "0123456789abcdef").unwrap();
    assert_eq!(_x16_derived, x16);
    let seed = derive_seed_for_account_fields(&x16, &context, &mid, &sinf2).unwrap();
    assert_eq!(seed, expected);

    let seed2 = derive_seed_for_sinf2(&sids, "0123456789abcdef", &mid, &sinf2).unwrap();
    assert_eq!(seed2, expected);

    assert_eq!(
        derive_seed_for_sinf2(&sids, "0123456789abcdef", &[0u8; 59], &sinf2)
            .unwrap_err()
            .to_string(),
        "mid60 must be 60 bytes, got 59"
    );
}

#[test]
fn classic_seed_context_paths_and_fallback() {
    let sinf2 = from_hex(SINF2);
    let expected = from_hex(SEED);
    let mid: Vec<u8> = (0u8..60).collect();
    let x16 = from_hex(X16);
    let sids = from_hex(SIDS_1);
    let (_x16_derived, context) =
        reprise_crypto::classic_sids::derive_account_fields(&sids, "0123456789abcdef").unwrap();

    let fields_ctx = ClassicSeedContext::new()
        .with_account_fields(&x16, &context, &mid)
        .unwrap();
    assert!(fields_ctx.has_account_material());
    assert_eq!(
        fields_ctx.resolve_seed(&sinf2).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        fields_ctx.resolve_seed(&sinf2).unwrap(),
        Some(expected.clone()),
        "cached resolution returns the same bytes"
    );

    let material_ctx = ClassicSeedContext::new()
        .with_account_material(&sids, "0123456789abcdef", &mid)
        .unwrap();
    assert_eq!(
        material_ctx.resolve_seed(&sinf2).unwrap(),
        Some(expected.clone())
    );

    let empty_ctx = ClassicSeedContext::new();
    assert!(!empty_ctx.has_account_material());
    assert_eq!(empty_ctx.resolve_seed(&sinf2).unwrap(), None);

    let fallback = vec![0xABu8; 512];
    let fallback_ctx = ClassicSeedContext::new().with_fallback_seed(&fallback).unwrap();
    assert_eq!(
        fallback_ctx.resolve_seed(&sinf2).unwrap(),
        Some(fallback[..384].to_vec())
    );
    assert_eq!(
        ClassicSeedContext::new()
            .with_fallback_seed(&[0u8; 383])
            .err()
            .unwrap()
            .to_string(),
        "fallback_seed must be 384 bytes, got 383"
    );

    let mut mutable_ctx = ClassicSeedContext::new();
    mutable_ctx.set_account_fields(&x16, &context, &mid).unwrap();
    assert_eq!(
        mutable_ctx.resolve_seed(&sinf2).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        mutable_ctx
            .set_account_fields(&[0u8; 15], &context, &mid)
            .unwrap_err()
            .to_string(),
        "x16 must be 16 bytes, got 15"
    );
}

#[test]
fn process_global_account_material_and_cache() {
    let sinf2 = from_hex(SINF2);
    let sids = from_hex(SIDS_1);
    let expected = from_hex(SEED);
    let mid: Vec<u8> = (0u8..60).collect();

    clear_account_material();
    assert!(!account_material_bound());
    assert_eq!(resolve_seed_for_sinf2(&sinf2).unwrap(), None);

    set_account_material(&sids, "0123456789abcdef", &mid).unwrap();
    assert!(account_material_bound());
    assert_eq!(
        resolve_seed_for_sinf2(&sinf2).unwrap(),
        Some(expected.clone())
    );
    assert_eq!(
        resolve_seed_for_sinf2(&sinf2).unwrap(),
        Some(expected.clone())
    );

    assert_eq!(
        set_account_material(&sids, "0123456789abcdef", &[0u8; 59])
            .err()
            .unwrap()
            .to_string(),
        "mid60 must be 60 bytes, got 59"
    );
    assert_eq!(
        set_account_material(b"invalid-sids", "0123456789abcdef", &mid)
            .err()
            .unwrap()
            .to_string(),
        "invalid sids length"
    );
    clear_account_material();
    assert!(!account_material_bound());
    assert_eq!(resolve_seed_for_sinf2(&sinf2).unwrap(), None);
}

/// hiro `_make_fake_sinf2` equivalent: a sinf2 with a proper `04 10` IV marker
/// and a `04 82 01 5c` track block, valid enough for the VM to run on the
/// synthetic vectors pinned by the crate's unit tests.
fn fake_sinf2(track_type: u32, header_iv: [u8; 16], sinf_iv: [u8; 16], sinf_body: &[u8]) -> Vec<u8> {
    assert_eq!(sinf_body.len(), 320);
    let mut out = vec![0u8; 64];
    out.extend_from_slice(&[0x04, 0x10]);
    out.extend_from_slice(&header_iv);
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&[0x04, 0x82, 0x01, 0x5c]);
    out.extend_from_slice(&track_type.to_be_bytes());
    out.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
    out.extend_from_slice(&[0x05, 0x00, 0x00, 0x02]);
    out.extend_from_slice(&sinf_iv);
    out.extend_from_slice(sinf_body);
    out.extend_from_slice(&[0u8; 64]);
    out
}

fn pattern(mul: usize, add: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * mul + add) & 0xff) as u8).collect()
}

#[test]
fn derive_asset_keys_resolved_plumbing() {
    use std::cell::RefCell;

    use reprise_crypto::classic::{derive_asset_keys_resolved, SEED_NOT_CONFIGURED};

    // Track routing in resolve_sinf_tracks is driven purely by the sinf track
    // id, so the sinf2 payload only needs to be non-empty here: the resolver
    // returns before the VM runs. fake_sinf2 gives a well-formed blob anyway.
    let video_sinf = fake_sinf2(0x25, [1u8; 16], [2u8; 16], &vec![7u8; 320]);
    let audio_sinf = fake_sinf2(0x24, [3u8; 16], [4u8; 16], &vec![9u8; 320]);
    let subtitle_sinf = fake_sinf2(0x23, [5u8; 16], [6u8; 16], &vec![11u8; 320]);

    // Empty entries error before the resolver is ever consulted.
    let seen = RefCell::new(0usize);
    let err = derive_asset_keys_resolved(&[], true, true, &|_| {
        *seen.borrow_mut() += 1;
        Ok(None)
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "Classic asset contains no sinf2 entries");
    assert_eq!(*seen.borrow(), 0);

    // The resolver receives each sinf2 blob; None -> hiro's "not configured".
    let seen_blobs = RefCell::new(Vec::new());
    let err = derive_asset_keys_resolved(
        &[(1i32, video_sinf.clone())],
        true,
        true,
        &|bytes| {
            seen_blobs
                .borrow_mut()
                .push(u32::from_be_bytes(bytes[102..106].try_into().unwrap()));
            Ok(None)
        },
    )
    .unwrap_err();
    assert_eq!(err.to_string(), SEED_NOT_CONFIGURED);
    assert_eq!(*seen_blobs.borrow(), vec![0x25]);

    // Resolver failures propagate verbatim.
    let err = derive_asset_keys_resolved(&[(1i32, video_sinf.clone())], true, true, &|_| {
        Err(reprise_crypto::Error::new("boom"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "boom");

    // Subtitle filtering: a subtitle-only asset is resolved when subtitles are
    // included, and skipped entirely (resolver never consulted) when not.
    let seen_sub = RefCell::new(Vec::new());
    let err = derive_asset_keys_resolved(
        &[(3i32, subtitle_sinf.clone())],
        true,
        true,
        &|bytes| {
            seen_sub
                .borrow_mut()
                .push(u32::from_be_bytes(bytes[102..106].try_into().unwrap()));
            Ok(None)
        },
    )
    .unwrap_err();
    assert_eq!(err.to_string(), SEED_NOT_CONFIGURED);
    assert_eq!(*seen_sub.borrow(), vec![0x23]);

    let seen_sub_off = RefCell::new(0usize);
    let err = derive_asset_keys_resolved(
        &[(3i32, subtitle_sinf.clone())],
        true,
        false,
        &|_| {
            *seen_sub_off.borrow_mut() += 1;
            Ok(None)
        },
    )
    .unwrap_err();
    assert_eq!(err.to_string(), "Classic asset had no supported track sinf2 entries");
    assert_eq!(*seen_sub_off.borrow(), 0);

    // An audio-only asset routes tid=2 to the audio track when is_video=false.
    let seen_audio = RefCell::new(Vec::new());
    let _ = derive_asset_keys_resolved(
        &[(2i32, audio_sinf.clone())],
        false,
        true,
        &|bytes| {
            seen_audio
                .borrow_mut()
                .push(u32::from_be_bytes(bytes[102..106].try_into().unwrap()));
            Ok(None)
        },
    );
    assert_eq!(*seen_audio.borrow(), vec![0x24]);
}
