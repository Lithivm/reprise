use reprise_crypto::kbsync::{
    decode_padded_integer, decrypt_kbsync, derive_inner_key, generate_kbsync,
    generate_kbsync_for_guid, hardware_from_guid, padded_integer, verify_kbsync,
    InnerPlaintextOptions, KbsyncOptions, KBSYNC_HEADER, KBSYNC_LENGTH,
};

const DSID: u64 = 0x0123456789ABCDEF;
const CONTEXT: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
const PAYLOAD48: [u8; 48] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48,
];
const TRAILER16: [u8; 16] = [
    101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116,
];

fn hardware(length: usize) -> Vec<u8> {
    (0..length).map(|i| ((i * 13 + 7) & 0xFF) as u8).collect()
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

fn deterministic_options() -> KbsyncOptions<'static> {
    KbsyncOptions {
        context: Some(&CONTEXT),
        inner: InnerPlaintextOptions {
            tx_type: 1,
            rand1: Some(0x12345),
            rand52: Some(0x6789),
            nonce31: Some(0x13579BDF),
            payload48: Some(&PAYLOAD48),
            trailer16: Some(&TRAILER16),
        },
    }
}

#[test]
fn hardware_from_guid_variants_and_errors() {
    assert_eq!(
        hardware_from_guid("604D45F6536A").unwrap(),
        vec![0x60, 0x4d, 0x45, 0xf6, 0x53, 0x6a]
    );
    let mid18: Vec<u8> = (1..=18u8).collect();
    let dotted = format!("{}.00000000000000.00000000000000", hex(&mid18));
    assert_eq!(hardware_from_guid(&dotted).unwrap(), mid18);
    let hw20: Vec<u8> = (1..=20u8).collect();
    assert_eq!(hardware_from_guid(&hex(&hw20)).unwrap(), hw20);
    for bad in [
        "",
        "   ",
        "zzzz",
        "01020304",
        &"00".repeat(10),
    ] {
        assert!(hardware_from_guid(bad).is_err(), "{bad:?}");
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn padded_integer_roundtrip_and_bounds() {
    for value in [0u32, 1, 52, 0x12345, (1 << 27) - 1] {
        let r = 0x5A3C91E7u32;
        let enc = padded_integer(value, r).unwrap();
        let (dec_value, dec_rand) = decode_padded_integer(enc).unwrap();
        assert_eq!(dec_value, value);
        let width = if value == 0 {
            1
        } else {
            32 - value.leading_zeros()
        };
        let mask = if 27 - width >= 32 {
            u32::MAX
        } else {
            (1u32 << (27 - width)) - 1
        };
        assert_eq!(dec_rand, r & mask);
    }
    assert!(padded_integer((1 << 27) as u32, 0).is_err());
}

#[test]
fn fixtures_generate_and_decrypt_exactly() {
    for length in [6usize, 18, 20] {
        let name = format!("kbsync_{length}.bin");
        let expected = fixture(&name);
        let hw = hardware(length);
        let packet = generate_kbsync(DSID, &hw, &deterministic_options()).unwrap();
        assert_eq!(packet, expected, "{name}");
        assert_eq!(packet.len(), KBSYNC_LENGTH);
        assert_eq!(&packet[..4], &KBSYNC_HEADER);
        assert!(verify_kbsync(&packet, DSID, &hw));
        assert!(packet[4..16].iter().all(|b| *b != 0));

        let parsed = decrypt_kbsync(&packet, DSID, &hw).unwrap();
        assert_eq!(parsed.record_length, 0x69);
        assert_eq!(parsed.magic_hi, 0x0149);
        assert_eq!(parsed.field_42, 0x0042);
        assert_eq!(parsed.tlv_tag, 0x0006);
        assert_eq!(parsed.tlv_len, 0x0004);
        assert_eq!(parsed.tx_type, 1);
        assert_eq!(parsed.sub_len, 0x41);
        assert_eq!(parsed.sub_version, 1);
        assert_eq!(parsed.padded_1_val, 1);
        assert_eq!(parsed.fixed_magic, 0x92DA105C);
        assert_eq!(parsed.padded_52_val, 52);
        assert_eq!(parsed.nonce31, 0x13579BDF);
        assert_eq!(parsed.payload48, PAYLOAD48);
        assert_eq!(parsed.trailer16, TRAILER16);
        assert!(parsed.payload48.iter().all(|b| *b != 0));
        assert!(parsed.trailer16.iter().all(|b| *b != 0));
        assert_eq!(parsed.padding19, vec![0u8; 19]);
        assert_eq!(parsed.context, CONTEXT);
    }
}

#[test]
fn generate_verify_decrypt_roundtrip_random_and_tamper() {
    for length in [6usize, 18, 20] {
        let hw = hardware(length);
        let packet = generate_kbsync(
            DSID,
            &hw,
            &KbsyncOptions {
                inner: InnerPlaintextOptions {
                    tx_type: 1,
                    ..InnerPlaintextOptions::default()
                },
                ..KbsyncOptions::default()
            },
        )
        .unwrap();
        assert_eq!(packet.len(), 164);
        assert_eq!(&packet[..4], &KBSYNC_HEADER);
        assert!(verify_kbsync(&packet, DSID, &hw));
        assert!(packet[4..16].iter().all(|b| *b != 0));
        let parsed = decrypt_kbsync(&packet, DSID, &hw).unwrap();
        assert!(parsed.payload48.iter().all(|b| *b != 0));
        assert!(parsed.trailer16.iter().all(|b| *b != 0));
        assert!(parsed.nonce31 < 0x80000000);
        assert_eq!(parsed.tx_type, 1);

        let mut bad_mac = packet.clone();
        let last = bad_mac.len() - 1;
        bad_mac[last] ^= 0x01;
        assert!(!verify_kbsync(&bad_mac, DSID, &hw));
        assert!(decrypt_kbsync(&bad_mac, DSID, &hw).is_err());
        assert!(!verify_kbsync(&packet, DSID + 1, &hw));
        let mut bad_hw = hw.clone();
        bad_hw[0] ^= 0x01;
        assert!(!verify_kbsync(&packet, DSID, &bad_hw));
    }
}

#[test]
fn deterministic_replay_and_invalid_inputs() {
    let guid = "112233445566";
    let hw = bytes_from_hex(guid);
    let input_equals = |packet: Vec<u8>| {
        let packet2 = generate_kbsync(DSID, &hw, &deterministic_options()).unwrap();
        assert_eq!(packet, packet2);
    };
    let pkt1 = generate_kbsync_for_guid(DSID, guid, &deterministic_options()).unwrap();
    input_equals(pkt1);

    assert!(derive_inner_key(0, &[0u8; 6], &CONTEXT).is_err());
    assert!(derive_inner_key(DSID, &[0u8; 7], &CONTEXT).is_err());
    assert!(derive_inner_key(DSID, &[0u8; 6], &[0u8; 11]).is_err());

    assert!(decrypt_kbsync(&[0u8; 163], DSID, &hw).is_err());
    let mut bad_header = fixture("kbsync_6.bin");
    bad_header[0] ^= 0xFF;
    assert!(decrypt_kbsync(&bad_header, DSID, &hardware(6)).is_err());
    assert!(!verify_kbsync(&bad_header, DSID, &hardware(6)));
}

fn bytes_from_hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}
