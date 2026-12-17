use reprise_crypto::sbsync::{
    build_bootstrap_plaintext_592, build_plaintext_672, decrypt_sbsync, generate_sbsync,
    machine_id18_from_guid, parse_bootstrap_plaintext_592, parse_plaintext_672, PlaintextOptions,
    SbsyncOptions, BOOTSTRAP_TLV10, BOOTSTRAP_TLV13, FSI_EXPIRY_WINDOW_SECONDS, TLV12_CONST16,
    TLV13_CONST12, TLV_TAGS,
};

const DSID: u64 = 0x3E843A243;
const TS: u64 = 1700000000;
const MACHINE_ID_18: [u8; 18] = [
    0x3b, 0x28, 0xf7, 0x39, 0xc3, 0x31, 0x97, 0x08, 0x34, 0x7d, 0xde, 0x18, 0x36, 0xc1, 0xab,
    0x6e, 0xb6, 0x6a,
];

fn in60() -> Vec<u8> {
    (0..60u16).map(|i| ((i * 3 + 1) & 0xFF) as u8).collect()
}

fn context() -> Vec<u8> {
    (0..12u8).collect()
}

fn tlv8() -> Vec<u8> {
    (0..48u8).collect()
}

fn tlv9() -> Vec<u8> {
    (0..16u8).collect()
}

fn tlv10() -> Vec<u8> {
    (0..103u16).map(|i| ((i * 7) & 0xFF) as u8).collect()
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

fn pads_for(bootstrap: bool) -> Vec<Vec<u8>> {
    let value_lens = [
        4usize,
        8,
        4,
        4,
        4,
        8,
        60,
        4,
        48,
        16,
        if bootstrap { BOOTSTRAP_TLV10.len() } else { 103 },
        8,
        16,
        if bootstrap { BOOTSTRAP_TLV13.len() } else { 12 },
    ];
    let mut pads = Vec::new();
    for (idx, (spec, vlen)) in TLV_TAGS.iter().zip(value_lens).enumerate() {
        let plen = if bootstrap && idx == 10 {
            32
        } else {
            spec.padded_len
        };
        let pad_len = plen - vlen;
        pads.push(
            (0..pad_len)
                .map(|j| ((idx * 17 + j) & 0xFF) as u8)
                .collect(),
        );
    }
    pads
}

fn build_options(
    sync_type: u64,
    bootstrap: bool,
    pads: Vec<Vec<u8>>,
) -> SbsyncOptions<'static> {
    SbsyncOptions {
        context: Some(Box::leak(context().into_boxed_slice())),
        bootstrap,
        plain: PlaintextOptions {
            timestamp: Some(TS),
            nonce4: Some(&[1, 2, 3, 4]),
            tlv8: Some(Box::leak(tlv8().into_boxed_slice())),
            tlv9: Some(Box::leak(tlv9().into_boxed_slice())),
            tlv10: Some(Box::leak(tlv10().into_boxed_slice())),
            tlv11: Some(Box::leak(
                (if sync_type == 303 {
                    TS
                } else {
                    TS + FSI_EXPIRY_WINDOW_SECONDS
                })
                .to_be_bytes()
                .to_vec()
                .into_boxed_slice(),
            )),
            tlv12: None,
            tlv13: None,
            tlv_pads: Some(Box::leak(pads.into_boxed_slice())),
        },
    }
}

#[test]
fn machine_id18_from_guid_validates_first_segment() {
    let guid = "3b28f739c3319708347dde1836c1ab6eb66a.11223344556677.00000000000000.aabbccddeeff00.00000000000000.00000000000000";
    assert_eq!(machine_id18_from_guid(guid).unwrap(), MACHINE_ID_18);
    assert!(machine_id18_from_guid("").is_err());
    assert!(machine_id18_from_guid("   ").is_err());
    assert!(machine_id18_from_guid("abc.def").is_err());
    assert!(machine_id18_from_guid(&format!("{}.x", "z".repeat(36))).is_err());
    assert!(machine_id18_from_guid("ab").is_err());
}

#[test]
fn fixtures_generate_and_decrypt_exactly() {
    let cases = [
        ("sbsync_708.bin", 302u64, false),
        ("sbsync_303_708.bin", 303u64, false),
        ("sbsync_628.bin", 308u64, true),
    ];
    for (name, sync_type, bootstrap) in cases {
        let expected = fixture(name);
        let options = build_options(sync_type, bootstrap, pads_for(bootstrap));
        let packet = generate_sbsync(DSID, sync_type, &in60(), &MACHINE_ID_18, &options).unwrap();
        assert_eq!(packet, expected, "{name}");
        assert_eq!(packet.len(), if bootstrap { 628 } else { 708 });

        let decrypted = decrypt_sbsync(&expected, DSID, &MACHINE_ID_18).unwrap();
        assert!(decrypted.header_ok);
        assert!(decrypted.mac_ok);
        assert_eq!(decrypted.context, context());
        assert_eq!(decrypted.plaintext.len(), if bootstrap { 592 } else { 672 });
        assert_eq!(decrypted.tlvs.len(), 14);
        let tlvs = &decrypted.tlvs;
        for (idx, tlv) in tlvs.iter().enumerate() {
            assert_eq!(tlv.idx, idx);
            assert!(tlv.tag_ok, "{name} TLV #{idx} tag");
            assert!(tlv.plen_ok, "{name} TLV #{idx} plen");
            assert!(tlv.vlen_default_ok, "{name} TLV #{idx} vlen");
            assert_eq!(tlv.pad, pads_for(bootstrap)[idx], "{name} TLV #{idx} pad");
        }
        assert_eq!(tlvs[0].val, (sync_type as u32).to_be_bytes());
        assert_eq!(tlvs[1].val, DSID.to_be_bytes());
        assert_eq!(tlvs[5].val, TS.to_be_bytes());
        assert_eq!(tlvs[6].val, in60());
        assert_eq!(tlvs[7].val, vec![1, 2, 3, 4]);
        assert_eq!(tlvs[8].val, tlv8());
        let expiry = if sync_type == 303 {
            TS
        } else {
            TS + FSI_EXPIRY_WINDOW_SECONDS
        };
        if bootstrap {
            assert_eq!(tlvs[9].val, vec![0u8; 16]);
            assert_eq!(tlvs[10].val, BOOTSTRAP_TLV10.to_vec());
            assert_eq!(tlvs[10].plen, 32);
            assert_eq!(tlvs[11].val, vec![0u8; 8]);
            assert_eq!(tlvs[12].val, TLV12_CONST16.to_vec());
            assert_eq!(tlvs[13].val, BOOTSTRAP_TLV13.to_vec());
        } else {
            assert_eq!(tlvs[9].val, tlv9());
            assert_eq!(tlvs[10].val, tlv10());
            assert_eq!(tlvs[11].val, expiry.to_be_bytes());
            assert_eq!(tlvs[12].val, TLV12_CONST16.to_vec());
            assert_eq!(tlvs[13].val, TLV13_CONST12.to_vec());
        }
    }
}

#[test]
fn random_defaults_roundtrip_and_parse_helpers() {
    let options = SbsyncOptions {
        context: Some(&context()),
        ..SbsyncOptions::default()
    };
    let packet = generate_sbsync(DSID, 302, &in60(), &MACHINE_ID_18, &options).unwrap();
    assert_eq!(packet.len(), 708);
    let decrypted = decrypt_sbsync(&packet, DSID, &MACHINE_ID_18).unwrap();
    assert!(decrypted.header_ok && decrypted.mac_ok);
    assert_eq!(decrypted.tlvs.len(), 14);
    assert!(decrypted.tlvs.iter().all(|t| t.tag_ok && t.plen_ok));
    let parsed = parse_plaintext_672(&decrypted.plaintext).unwrap();
    assert_eq!(parsed, decrypted.tlvs);
    assert_eq!(parsed[0].val, 302u32.to_be_bytes());

    let plain = build_plaintext_672(DSID, 303, &in60(), &PlaintextOptions::default()).unwrap();
    let tlvs = parse_plaintext_672(&plain).unwrap();
    let ts = u64::from_be_bytes(tlvs[5].val.clone().try_into().unwrap());
    assert_eq!(u64::from_be_bytes(tlvs[11].val.clone().try_into().unwrap()), ts);

    let bootstrap_plain =
        build_bootstrap_plaintext_592(DSID, 308, &in60(), &PlaintextOptions::default()).unwrap();
    assert_eq!(bootstrap_plain.len(), 592);
    let parsed = parse_bootstrap_plaintext_592(&bootstrap_plain).unwrap();
    assert_eq!(parsed.len(), 14);
    assert_eq!(parsed[10].val, BOOTSTRAP_TLV10.to_vec());
    assert!(parsed.iter().all(|t| t.tag_ok && t.plen_ok && t.vlen_default_ok));

    let boot_options = SbsyncOptions {
        context: Some(&context()),
        bootstrap: true,
        ..SbsyncOptions::default()
    };
    let boot_packet =
        generate_sbsync(DSID, 308, &in60(), &MACHINE_ID_18, &boot_options).unwrap();
    assert_eq!(boot_packet.len(), 628);
    assert!(decrypt_sbsync(&boot_packet, DSID, &MACHINE_ID_18).unwrap().mac_ok);
}

#[test]
fn decrypt_and_builder_validation_errors() {
    let packet = fixture("sbsync_708.bin");
    assert!(decrypt_sbsync(&packet[..707], DSID, &MACHINE_ID_18).is_err());
    assert!(decrypt_sbsync(b"short", DSID, &MACHINE_ID_18).is_err());

    let wrong_dsid = decrypt_sbsync(&packet, DSID + 1, &MACHINE_ID_18).unwrap();
    assert!(wrong_dsid.header_ok);
    assert!(!wrong_dsid.mac_ok);
    assert!(wrong_dsid.tlvs.is_empty());

    let mut tampered = packet.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xFF;
    let decoded = decrypt_sbsync(&tampered, DSID, &MACHINE_ID_18).unwrap();
    assert!(!decoded.mac_ok);

    assert!(parse_plaintext_672(&[0u8; 671]).is_err());
    assert!(parse_bootstrap_plaintext_592(&[0u8; 592]).is_err());

    assert!(build_plaintext_672(DSID, 302, &[0u8; 59], &PlaintextOptions::default()).is_err());
    let empty10 = PlaintextOptions {
        tlv10: Some(&[]),
        ..PlaintextOptions::default()
    };
    assert!(build_plaintext_672(DSID, 302, &in60(), &empty10).is_err());
    let long10 = vec![0u8; 113];
    let long10_options = PlaintextOptions {
        tlv10: Some(&long10),
        ..PlaintextOptions::default()
    };
    assert!(build_plaintext_672(DSID, 302, &in60(), &long10_options).is_err());
    let bad_pads = vec![Vec::new(); 13];
    let pad_options = PlaintextOptions {
        tlv_pads: Some(&bad_pads),
        ..PlaintextOptions::default()
    };
    assert!(build_plaintext_672(DSID, 302, &in60(), &pad_options).is_err());
    let wrong_pad = vec![Vec::new(); 14];
    let wrong_pad_options = PlaintextOptions {
        tlv_pads: Some(&wrong_pad),
        ..PlaintextOptions::default()
    };
    assert!(build_plaintext_672(DSID, 302, &in60(), &wrong_pad_options).is_err());
}
