use reprise_crypto::classic_seed_expand::derive_seed;

fn decode_hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).expect("hex digit") as u8;
        let lo = (pair[1] as char).to_digit(16).expect("hex digit") as u8;
        out.push((hi << 4) | lo);
    }
    out
}

fn inputs() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let x16: Vec<u8> = (0..16u8).collect();
    let context: Vec<u8> = (0..384usize)
        .map(|i| {
            (((i as u32 * 7 + 3) ^ ((i as u32 >> 3) * 13)) & 0xFF) as u8
        })
        .collect();
    let key: Vec<u8> = (0..60usize)
        .map(|i| (((i as u32 * 11 + 5) ^ ((i as u32) << 1)) & 0xFF) as u8)
        .collect();
    (x16, context, key)
}

const VECTORS: [(&str, &str, &str); 4] = [
    (
        "1df38f07cd930129b5f2e265d58b8d012233cd35b2b891ab3052df3924bf2f565d5bda96af576bc4bad5947ca01ee24f7199b7fb068a5a08fd65b585edd436e157b5e940f37ca4b8c1786bf41742e696256e948b72a40dcacf7850f2b5092c530c3188ede81ec601a059f71aaaeda2308c8a363eeeddf3bc909e53a387e613515fc5adb0394e1267c87f5da0624616536093f92ef3e96c003dd155ba0fcac8a8c21c1a69e25afcb592ad62e727e1c910e491a2736c531d16b7b5bacfa7777ddfa0436bdac031cb22ddd1d69bb0edbe632a0a7fde9004878d84e2529ee6d05bbdf2dfc663419ba07fe765ab1ddbfc8a8398100750ad39e626b0a8318928a46879424fecc9413d97f99b9fc675afc42a1113d6ca5a43c8480e2c95a77792b15425543dcc89dfb31a5490f73fc64281be2f61a02ec746d37088b0ca01ae738f051bb25582352ffe729f1e0f3f631bc8328fd603064de5467ff7e8b5fb5d5ea890fca8403952ec8608b202b85b370428ef34387f09c0a603965738f82241406d543c",
        "0",
        "0",
    ),
    (
        "fc7fe3f4af642852229e2c1db4983a12557730f89c066bca3a71ed6432cf601a6fb3bf0366713f2ee474cf1e8084faf934ef2fea16af0ae0c264cd50540444929b9b6886d7fd0012e9b153491492b1c0ee72ba6218f1bbddff33a2f9afe28666b6f52a73fe0e1e5895f0e5737cd10de25d5e2bb1f48de4f16b460b8bc6dce4ea1b6a7373c7fb2d23f119e40e5ffff62ce78741f1cce6b3d86922e25cae5fee40ab18f0fb6a9b1f11aab256285ea109a7267816eeeb6338ced2e0dd52711e1b610a6ffc466468a86a9dc394bd31ce2990da8e0ffb72b61f3b7386fb9d846ebdddd08a9ee8eb4b935b6afcb84f6bf4848ecece03d9d4a60b7ef14fc0b19cca28d2bcce19ad72112bf299bdf8af8f0cac90aac1cd68eb3999eaf3f91576017f2735e741f4342f08968cf9aa94d791884a7a49585ebfd2f7971a782d46c2bd80922f5c0399975b3d6dcf8702b6e57fb0d0941123fc1ee9d5ca185a25d1d6f83483c5102d55938f0117140beb42d8c8c1a66fe87d392a0a20f7f42ef977402e6881bf",
        "1311768467463790320",
        "18364758544493064720",
    ),
    (
        "434d0b30c5b6c1a8b06b94e68891f4ef07d37edf72fc3ab22e24857c1f5aae3d5e33209d31cd38880bffb92973df249e5c0583606b6574e12cc8ff9a042d8f17acb8054ebc73fba8c7c99da3dd726b3c594166e6cfe827275a327356cc2b7134ed37719fdb45da73516449a0540ca33384876e2487246732effdbbf420b0451a5232a34f9468abf26cf390109949e97d27ddbc93f5e2a960c562bd3fb41ea6e9f76640a86532e1ca10a728d6c49bc6539700ddd7a10f6b593bd6d3671c1c06179527c6e86781feef70dcf73b376ad621fbfe4769613690dff68d4271727530606f551e59fa48f97068c6cd010b5ac8cefd2a8a0279265b6ceb34a2199e04c6730b5be4c7b05a5c5c2051ddff1e93448ce96323f1a524431a8203e064828a75da6c4c3e31e48e991ae849e2de336a78dc3960f3cf66545e4b3b87e5472b458df7d5465ccbd0cbd7d3b8c8211debad521844f9a173dcbf0c148b6870e3b25dc29297e92cc74519f74acd6a6460a1da87604c97aa1157e438d4cd16cc7265b3495b",
        "4294967296",
        "4294967295",
    ),
    (
        "e471698421ed387244b4441b318c12c3aa103e24bde7d903e136b48608c23e80517108a9a5e7e7dd3da42d15c47b57b3299f811858db268f7acfda8b402808c82d53152775d99d28e1de87778e50b3f4a3c37b07646a267daffcedd3c8d30adb4ed56010358df9b780de028282aac82f8ed95549751a3bff9ccc13734055e765b71919925728a267218152bb926b88d5f41a115b258f774b2077f29402300fe7207c303304f42fc339c158239edc196eacc766f8b231fbd036ad41a5a166aa2a378586b5950cf4e410f0aea786cad93e54bf09d7453b370ff48c608c79932d946637bfd60525bb2ae53229bcab6f21f1add880855578c5aa1079c638a80038be3ec3a46cb8e6b422bf929106f3f100cc9b0506263e8ef235a050707f751c64f48c6e4adf8338cdae696bae2e344584767282f5babf47cea7ebdc69d4939290bda3f0919cf091946447c66c378fd0df78da34cd93baee98c015c9852f0d6ddb7f0755336f9d95d14d188d3b7c4bc8e9a56670c0346011eaa9c117df84d2d0353e",
        "42",
        "99",
    ),
];

#[test]
fn matches_python_reference_vectors() {
    let (x16, context, key) = inputs();
    let metas: [(u64, u64); 4] = [
        (0, 0),
        (0x123456789A_BCDEF0, 0xFEDCBA98_76543210),
        (0x1_00000000, 0xFFFFFFFF),
        (42, 99),
    ];
    for (idx, (expected_hex, _, _)) in VECTORS.iter().enumerate() {
        let (a, b) = metas[idx];
        let out = derive_seed(&x16, &context, &key, a, b).expect("derive should succeed");
        assert_eq!(out, decode_hex(expected_hex), "vector {idx} mismatch");
    }
}

#[test]
fn validation_errors() {
    let (x16, context, key) = inputs();

    let err = derive_seed(&x16[..15], &context, &key, 0, 0).unwrap_err();
    assert_eq!(err.to_string(), "x16 must be 16 bytes, got 15");

    let err = derive_seed(&x16, &context[..383], &key, 0, 0).unwrap_err();
    assert_eq!(err.to_string(), "context must be 384 bytes, got 383");

    let err = derive_seed(&x16, &context, &key[..59], 0, 0).unwrap_err();
    assert_eq!(err.to_string(), "descriptor key must be 60 bytes, got 59");
}
