use reprise_crypto::classic_keybag::{
    decrypt_408, decrypt_subkeybag, derive_h3_account_fields, parse_sbsync_tlvs, run439,
    traw_from_sbsync, x16_from_traw, SubkeybagResult,
};

fn hexd(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    assert!(digits.len() % 2 == 0);
    let mut out = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks_exact(2) {
        let hi = match pair[0] {
            b'0'..=b'9' => pair[0] - b'0',
            b'a'..=b'f' => pair[0] - b'a' + 10,
            _ => panic!("bad hex"),
        };
        let lo = match pair[1] {
            b'0'..=b'9' => pair[1] - b'0',
            b'a'..=b'f' => pair[1] - b'a' + 10,
            _ => panic!("bad hex"),
        };
        out.push((hi << 4) | lo);
    }
    out
}

fn hx(v: &[u8]) -> String {
    v.iter().map(|b| format!("{b:02x}")).collect()
}

const PLAIN: &str = "0fce6514f2ff486000000010000000040000012e3199c6dc638821a99361ff1f8e338ed8f25c1ca100000010000000081122334455667788bf52e3ef28a7c35e5fcac2ce0b03ac4a00000010000000040000004257e54279baa2d1eb82c3d85731aec49c4e24b12200000010000000040000000075e8cd0424195b37edc82003991cf04adddb793e0000001000000004014900004e500d949bf28b75aa536cff191244a82046603d0000001000000008000000006b14f0806a862e72747deaf37cec558d741cf3f5000000400000003c000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3ba5f3da202c23cac3ac541d0500000010000000040102030436bcbb3e67f2f2237ea5af009c89d589224c9b380000004000000030000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f230f60409888b3d1596fbf63cffe2e295581caa1d0a845b3000000200000001000000000000000000000000000000000cf9b91e7d7bab8b179df4ea94d0efebf8ae076c3bcdfd5d80000002000000011000000000405060708090a0b0c0d0e0f10c2ac895fbf409a08ba41d25912387838ed5984ca76529d000000100000000800000000000000003e3e27344ef3091ec48273000e5f4895000000200000001000000001000000000000000000000000a8567f29b4ac4b609d3778831b48c593bdc367843cf56853000000100000000400000000bca79aad3b328ea448408ca2";

const EXPECTED_TLVS: [&str; 14] = [
    "0000012e",
    "1122334455667788",
    "00000042",
    "00000000",
    "01490000",
    "000000006b14f080",
    "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3b",
    "01020304",
    "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f",
    "00000000000000000000000000000000",
    "000000000405060708090a0b0c0d0e0f10",
    "0000000000000000",
    "00000001000000000000000000000000",
    "00000000",
];

const TRAW_RANGE: &str = "070f19b1070e5d41423ac015eca41e0dc60d31c6fee5c2d1b7e411e86e17eb4f93c65633c52ee99468a8597a11ea73db19a6e7e6aae01bf31042086c0072ef3969adc22c72f3ebeffa7013c9a5de46cf713cf33c137f571a82f32ccb3565bb1cf6a39003d04a3301b9288e8a220cef5fc540a2921372f8f9d4968190bae1dfe1911b70d6cfc487e3c8ea58229dc9c875041477460c1194e9ffd3e5afe1129d5e4ff7d983efa94b52d824cc1b0afb4df5329c24ce9759ff58433a1bc0fdd1cf4abb2d969e09c4a4301a6903a04628725bd402c4f8d8364519ccf4d4280afdc182633f6f3430174938b48c7f9381c642fe0e5738074410030866ed7476a8a62c00";
const TRAW_ZERO: &str = "07f847c81b112fb46a29ba54205fa810764631c6fee5c2d1b7e411e86e17eb4f93c65633c52ee99468a8597a11ea73db19a6e7e6aae01bf31042086c0072ef3969adc22c72f3ebeffa7013c9a5de46cf713cf33c137f571a82f32ccb3565bb1cf6a39003d04a3301b9288e8a220cef5fc540a2921372f8f9d4968190bae1dfe1911b70d6cfc487e3c8ea58229dc9c875041477460c1194e9ffd3e5afe1129d5e4ff7d983efa94b52d824cc1b0afb4df5329c24ce9759ff58433a1bc0fdd1cf4abb2d969e09c4a4301a6903a04628725bd402c4f8d8364519ccf4d4280afdc182633f6f3430174938b48c7f9381c642fe0e5738074410030866ed7476a8a62c00";

#[test]
fn parse_sbsync_tlvs_valid() {
    let plain = hexd(PLAIN);
    let tlvs = parse_sbsync_tlvs(&plain).expect("valid sbsync plaintext");
    let expected: Vec<Vec<u8>> = EXPECTED_TLVS.iter().map(|s| hexd(s)).collect();
    assert_eq!(tlvs, expected);
}

#[test]
fn parse_sbsync_tlvs_errors() {
    assert_eq!(
        parse_sbsync_tlvs(b"short").unwrap_err().to_string(),
        "expected 16-byte-aligned sbsync plaintext"
    );
    assert_eq!(
        parse_sbsync_tlvs(&[0u8; 15]).unwrap_err().to_string(),
        "expected 16-byte-aligned sbsync plaintext"
    );
    let bad_len = hexd("0000000000000000000003e700000000");
    assert_eq!(
        parse_sbsync_tlvs(&bad_len).unwrap_err().to_string(),
        "invalid sbsync TLV lengths"
    );
    let few = hexd("00000000000000000000000000000000");
    assert_eq!(
        parse_sbsync_tlvs(&few).unwrap_err().to_string(),
        "invalid sbsync TLV layout"
    );
}

#[test]
fn traw_from_sbsync_vectors() {
    let plain = hexd(PLAIN);
    let mid18_range: Vec<u8> = (0u8..18).collect();
    let traw = traw_from_sbsync(&plain, &mid18_range).expect("traw range");
    assert_eq!(hx(&traw), TRAW_RANGE);
    let traw_zero = traw_from_sbsync(&plain, &[0u8; 18]).expect("traw zero");
    assert_eq!(hx(&traw_zero), TRAW_ZERO);
}

#[test]
fn traw_from_sbsync_errors() {
    let plain = hexd(PLAIN);
    assert_eq!(
        traw_from_sbsync(&plain, &[0u8; 17]).unwrap_err().to_string(),
        "mid18 must be 18 bytes"
    );
    let short_tlv8 = hexd("000000000000000000000010000000010000000000000000000000000000000000000000000000000000001000000001010000000000000000000000000000000000000000000000000000100000000102000000000000000000000000000000000000000000000000000010000000010300000000000000000000000000000000000000000000000000001000000001040000000000000000000000000000000000000000000000000000100000000105000000000000000000000000000000000000000000000000000010000000010600000000000000000000000000000000000000000000000000001000000001070000000000000000000000000000000000000000000000000000100000000800010203040506070000000000000000");
    assert_eq!(
        traw_from_sbsync(&short_tlv8, &[0u8; 18])
            .unwrap_err()
            .to_string(),
        "sbsync TLV#8 too short"
    );
}

#[test]
fn x16_from_traw_vectors() {
    let plain = hexd(PLAIN);
    let mid18_range: Vec<u8> = (0u8..18).collect();
    let traw_range = traw_from_sbsync(&plain, &mid18_range).unwrap();
    let traw_zero = traw_from_sbsync(&plain, &[0u8; 18]).unwrap();
    assert_eq!(
        hx(&x16_from_traw(&traw_range).unwrap()),
        "4b677040cd9759a423802433e57fda6e"
    );
    assert_eq!(
        hx(&x16_from_traw(&traw_zero).unwrap()),
        "ba370fbaa7b8e672a64f2119adf4c671"
    );
    let seq: Vec<u8> = (0..=255u8).collect();
    assert_eq!(
        hx(&x16_from_traw(&seq).unwrap()),
        "942483d99ab68bc8b553d5069360471c"
    );
    assert_eq!(
        x16_from_traw(b"short").unwrap_err().to_string(),
        "traw must be 256 bytes"
    );
}

#[test]
fn run439_vectors() {
    assert_eq!(
        hx(&run439(&[0u8; 16]).unwrap()),
        "2d5a3410949976d1ef8e06ed0c900fdf"
    );
    let seq: Vec<u8> = (0u8..16).collect();
    assert_eq!(
        hx(&run439(&seq).unwrap()),
        "0da2ca3cf0e885e1b33f4d073018d3b6"
    );
    assert_eq!(
        run439(&[0u8; 15]).unwrap_err().to_string(),
        "inr must be 16 bytes"
    );
}

#[test]
fn decrypt_408_vectors() {
    let key: Vec<u8> = (0u8..16).collect();
    let ct64: Vec<u8> = (0u8..64).collect();
    assert_eq!(
        hx(&decrypt_408(&ct64, &key).unwrap()),
        "4f916b90c6fb8d8acce9a84b1d3625c10ad18201e100e0996da679f827d399c1017c128044d2d1a7974f94583addcddcd2fa0c9469743996e1885b09bb16d43f"
    );
    let ct16: Vec<u8> = (0u8..16).collect();
    assert_eq!(
        hx(&decrypt_408(&ct16, &key).unwrap()),
        "4f916b90c6fb8d8acce9a84b1d3625c1"
    );
    assert_eq!(decrypt_408(&[], &key).unwrap(), Vec::<u8>::new());
    assert_eq!(
        decrypt_408(&ct16, &[0u8; 15]).unwrap_err().to_string(),
        "Y must be 16 bytes"
    );
    assert_eq!(
        decrypt_408(&[0u8; 17], &key).unwrap_err().to_string(),
        "ciphertext length must be a multiple of 16"
    );
}

const BAG: &str = "00080009000000004e3c9c70461abca237150eb70868e575cb2ff143e2b157791cd4cfb4dffe81e2f4f878fdefe215076d21bd7fc0ad0540cc2f0caabeca65917b7e73667e4dfbb1";
const BAG_PAD0: &str = "00080009000000000b0def1dd933f0f2daa616328d3d95b31d20090c7de2d8667983e9f1fc11b167785c597ed2e1ed04abcdd99bfe9f68d72e8648cf73788105901df1fefdce252e";
const BAG_HDR: &str = "0008000900000000795116b09c06d9f902ed60458de47e950c1998b9828e8971728f7a505b8bf479c3341524668d3a501fdebbdbd726fed0971ac82af64df030d17c67bd3ca82d6c";
const BAG_HMAC: &str = "00080009000000004e3c9c70461abca237150eb70868e5759ea8faf94e23f71a5856012e53d473c1b3a66f5c5bba09af5fe82a3b071656fb6531a208547614a0057070cd8f4b0086";
const BAG_PADBIG: &str = "00080009000000006c14079b1da09d08115329a5745fe88c354f54a80b3dc7e88eef0f774db0f554fbd8ac16a0e26ce9a820a95fbd396b7b93266565a907a08a694350a4768cd958";

#[test]
fn decrypt_subkeybag_valid() {
    let plain = hexd(PLAIN);
    let mid18: Vec<u8> = (0u8..18).collect();
    let res = decrypt_subkeybag(&hexd(BAG), &plain, 0x1122334455667788, &mid18).unwrap();
    let expected = SubkeybagResult {
        h2: hexd("00080009000a0002000102030405060708090a0be7a8e7052ac033626967fe750bddb303d84d36e8"),
        h3: hexd("000a0002000102030405060708090a0b"),
        inr: hexd("f6eb7e86da89898e5c72d2aaad9e061b")
            .try_into()
            .unwrap(),
        key_y: hexd("023875b4713503d4e308be6e52fb49fe")
            .try_into()
            .unwrap(),
        xraw: hexd("4b677040cd9759a423802433e57fda6e"),
    };
    assert_eq!(res, expected);
}

#[test]
fn decrypt_subkeybag_errors() {
    let plain = hexd(PLAIN);
    let mid18: Vec<u8> = (0u8..18).collect();
    let dsid = 0x1122334455667788u64;
    assert_eq!(
        decrypt_subkeybag(b"bad", &plain, dsid, &mid18)
            .unwrap_err()
            .to_string(),
        "invalid subKeyBag framing"
    );
    assert_eq!(
        decrypt_subkeybag(&hexd(BAG_PAD0), &plain, dsid, &mid18)
            .unwrap_err()
            .to_string(),
        "invalid 408230 padding length"
    );
    assert_eq!(
        decrypt_subkeybag(&hexd(BAG_PADBIG), &plain, dsid, &mid18)
            .unwrap_err()
            .to_string(),
        "invalid 408230 padding length"
    );
    assert_eq!(
        decrypt_subkeybag(&hexd(BAG_HDR), &plain, dsid, &mid18)
            .unwrap_err()
            .to_string(),
        "decrypted h2 header mismatch"
    );
    assert_eq!(
        decrypt_subkeybag(&hexd(BAG_HMAC), &plain, dsid, &mid18)
            .unwrap_err()
            .to_string(),
        "h2 HMAC verification failed"
    );
}

#[test]
fn derive_h3_account_fields_errors() {
    assert_eq!(
        derive_h3_account_fields(b"", "0123456789abcdef")
            .unwrap_err()
            .to_string(),
        "invalid sids length"
    );
    assert_eq!(
        derive_h3_account_fields(&hexd("000a0002"), "0123456789abcdef")
            .unwrap_err()
            .to_string(),
        "invalid sids length"
    );
}
