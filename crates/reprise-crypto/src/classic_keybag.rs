//! Pure-Rust Classic subKeyBag import and account-field derivation.
//!
//! Port of `hiro/classic_keybag.py`: decrypts a `00080009` subscription key
//! bag using the per-session sbsync plaintext and account identifiers via the
//! lifted `x16`, `439570`, and `408230` transforms, then decodes its h3
//! account fields (`x16`, `C384`) via `classic_sids`.

use std::sync::OnceLock;

use crate::aescrypto::{aes128_cbc_decrypt_nopad, aes128_ecb_encrypt};
use crate::error::{Error, Result};
use crate::md5::md5;
use crate::sbsync::{constant_time_eq, hmac_sha1};

fn hexd(s: &str) -> Vec<u8> {
    let digits: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if digits.len() % 2 != 0 {
        panic!("odd hex length");
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks_exact(2) {
        let hi = hexval(pair[0]);
        let lo = hexval(pair[1]);
        out.push((hi << 4) | lo);
    }
    out
}

fn hexval(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("invalid hex digit"),
    }
}

fn dec_byte(v: u8) -> u8 {
    (0xA7u16.wrapping_mul(v as u16).wrapping_add(0x12) & 0xFF) as u8
}

fn enc_byte(v: u8) -> u8 {
    (0x17u16.wrapping_mul(v as u16).wrapping_add(0x62) & 0xFF) as u8
}

fn dec_bytes(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&v| dec_byte(v)).collect()
}

fn enc_bytes(data: &[u8]) -> Vec<u8> {
    data.iter().map(|&v| enc_byte(v)).collect()
}

fn xtime(a: u8) -> u8 {
    if a & 0x80 != 0 {
        (a << 1) ^ 0x1B
    } else {
        a << 1
    }
}

fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn mod_pow(mut base: u8, mut exp: u32) -> u8 {
    let mut result = 1u8;
    while exp > 0 {
        if exp & 1 != 0 {
            result = result.wrapping_mul(base);
        }
        base = base.wrapping_mul(base);
        exp >>= 1;
    }
    result
}

fn rol8(x: u8, r: u8) -> u8 {
    let r = (r & 7) as u32;
    let v = x as u32;
    (((v << r) | (v >> (8 - r))) & 0xFF) as u8
}

fn rol8z(x: u8, r: u8) -> u8 {
    let r = r & 7;
    if r == 0 {
        0
    } else {
        let v = x as u32;
        (((v << r) | (v >> (8 - r as u32))) & 0xFF) as u8
    }
}

fn ror8z(x: u8, r: u8) -> u8 {
    let r = r & 7;
    if r == 0 {
        0
    } else {
        let v = x as u32;
        let r = r as u32;
        (((v >> r) | (v << (8 - r))) & 0xFF) as u8
    }
}

fn maj(a: u8, b: u8, c: u8) -> u8 {
    (a & b) | (c & (a | b))
}

fn mux(s: u8, a: u8, b: u8) -> u8 {
    (s & a) | ((!s) & b)
}

struct Tables {
    p0_raw: Vec<u8>,
    inr_mask: Vec<u8>,
    x_iv: Vec<u8>,
    h2_mac_key: Vec<u8>,
    x439_key1: [u8; 16],
    k26: Vec<u8>,
    x16_b_init: Vec<u8>,
    x16_c_init: Vec<u8>,
    x16_t_dec: Vec<u8>,
    x16_dec: [u8; 256],
    x16_enc: [u8; 256],
    x16_rol1: [u8; 256],
    x16_rol3: [u8; 256],
    x16_ror1: [u8; 256],
    x16_ror2: [u8; 256],
    x16_ror3: [u8; 256],
    sbox: [u8; 256],
    isbox: [u8; 256],
    te0: [u32; 256],
    te1: [u32; 256],
    te2: [u32; 256],
    te3: [u32; 256],
    td0: [u32; 256],
    td1: [u32; 256],
    td2: [u32; 256],
    td3: [u32; 256],
    out_tab: [[u8; 256]; 4],
    rk2: [u32; 44],
    h0: [u8; 256],
    h1: [u8; 256],
    h2: [u8; 256],
    h3: [u8; 256],
    c_pre: [u32; 4],
    rk_b: [[u32; 4]; 10],
}

fn unpack_u32x4(buf: &[u8]) -> [u32; 4] {
    [
        u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]),
        u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
        u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]),
        u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]),
    ]
}

fn init_aes_tables() -> (
    [u8; 256],
    [u8; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
    [u32; 256],
) {
    let mut exp = [0u8; 256];
    let mut log = [0u8; 256];
    let mut x = 1u8;
    for i in 0..255 {
        exp[i] = x;
        log[x as usize] = i as u8;
        x ^= xtime(x);
    }
    exp[255] = 1;

    let mut sbox = [0u8; 256];
    let mut isbox = [0u8; 256];
    for i in 0..256usize {
        let inv = if i == 0 {
            0u16
        } else {
            exp[255 - log[i] as usize] as u16
        };
        let s = (inv
            ^ ((inv << 1) | (inv >> 7))
            ^ ((inv << 2) | (inv >> 6))
            ^ ((inv << 3) | (inv >> 5))
            ^ ((inv << 4) | (inv >> 4))
            ^ 0x63) as u8;
        sbox[i] = s;
        isbox[s as usize] = i as u8;
    }

    let mut te0 = [0u32; 256];
    let mut te1 = [0u32; 256];
    let mut te2 = [0u32; 256];
    let mut te3 = [0u32; 256];
    let mut td0 = [0u32; 256];
    let mut td1 = [0u32; 256];
    let mut td2 = [0u32; 256];
    let mut td3 = [0u32; 256];
    for i in 0..256usize {
        let s = sbox[i] as u32;
        let s2 = xtime(sbox[i]) as u32;
        let s3 = s2 ^ s;
        te0[i] = (s2 << 24) | (s << 16) | (s << 8) | s3;
        te1[i] = (s3 << 24) | (s2 << 16) | (s << 8) | s;
        te2[i] = (s << 24) | (s3 << 16) | (s2 << 8) | s;
        te3[i] = (s << 24) | (s << 16) | (s3 << 8) | s2;

        let u = isbox[i];
        let e = gmul(u, 0x0E) as u32;
        let n = gmul(u, 0x09) as u32;
        let d = gmul(u, 0x0D) as u32;
        let b = gmul(u, 0x0B) as u32;
        td0[i] = (e << 24) | (n << 16) | (d << 8) | b;
        td1[i] = (b << 24) | (e << 16) | (n << 8) | d;
        td2[i] = (d << 24) | (b << 16) | (e << 8) | n;
        td3[i] = (n << 24) | (d << 16) | (b << 8) | e;
    }

    (sbox, isbox, te0, te1, te2, te3, td0, td1, td2, td3)
}

fn inv_mix_column_word(word: u32) -> u32 {
    let b0 = ((word >> 24) & 0xFF) as u8;
    let b1 = ((word >> 16) & 0xFF) as u8;
    let b2 = ((word >> 8) & 0xFF) as u8;
    let b3 = (word & 0xFF) as u8;
    let r0 = gmul(b0, 0x0E) ^ gmul(b1, 0x0B) ^ gmul(b2, 0x0D) ^ gmul(b3, 0x09);
    let r1 = gmul(b0, 0x09) ^ gmul(b1, 0x0E) ^ gmul(b2, 0x0B) ^ gmul(b3, 0x0D);
    let r2 = gmul(b0, 0x0D) ^ gmul(b1, 0x09) ^ gmul(b2, 0x0E) ^ gmul(b3, 0x0B);
    let r3 = gmul(b0, 0x0B) ^ gmul(b1, 0x0D) ^ gmul(b2, 0x09) ^ gmul(b3, 0x0E);
    ((r0 as u32) << 24) | ((r1 as u32) << 16) | ((r2 as u32) << 8) | r3 as u32
}

fn invert_byte_table(table: &[u8]) -> [u8; 256] {
    let mut inv = [0u8; 256];
    for (idx, &value) in table.iter().enumerate() {
        inv[value as usize] = idx as u8;
    }
    inv
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(build_tables)
}

fn build_tables() -> Tables {
    let s_tail = hexd(
        "615cc31cf832af9782204a861270fb4191eda0c670975ffb28227731b5e4bc1bc9\
         36973677ebd308e097c67fa5f50f568c670207c25857b9c12ab41840e6fb0b95d2\
         c0507770da815eec390268d98bd9a9af22ac1bee23278ab87a407d318a65ae1eb3\
         bce6299e116bb7753bd9d07d649b33a187fb51ff90fa8e26af98cf4de5b0d68e74\
         93216b7ac7e8af521d691b580f6dec24f1ee0e6208910772bc2a706f5e60eedafa\
         4c1561263e5e2a981df9e0a72b7bfe6213b19a7e66ebf7393c20c434d39aa36e82\
         074a9cadbe0caa5cc612",
    );
    let pre_plain0 = hexd("afe76991af30cd893ce46add020ab49d");
    let mask32 = hexd("4ba81b2fd060b67e6bd73371c80e4184d71d0e74b13137b9c2830b83059539c0");
    let inr_mask = hexd("0ae1c833b15d1936fd275f400358b352");
    let x_iv = hexd("d7a0ee73c681f9612df6e0bafd555f6f");
    let h2_mac_key = hexd("6e4f51c73e54d5566dc1db5dd913cd5f");
    let x439_key1_vec = hexd("08c502e482c99bed6584c9fd522b1695");
    let x439_key1: [u8; 16] = x439_key1_vec.try_into().expect("16-byte key");
    let k26 = hexd("ecec4848a4a49090ecec4848a4a49090ecec4848a4a45050acac");
    let x16_b_init = hexd(
        "12cfd5434fac4b99a780042aa8dfbf98ac7df3c38eff9c0e662e65b206029f5b\
         de5ea572a70e217d915e89ea188d6e3993e08574d71835ef5a2e553cfd25430b",
    );
    let x16_c_init = hexd(
        "fdb3b586200138a9015ad4a724a753acb8bb7b422ea8b0ba3f2daccd1ad9a7db\
         ec2cb797eb4af06fe12b93ec253ab6085fbf0ab70bd8cb161f266e1a13017a05",
    );
    let x16_t_dec = hexd(
        "42ae34cdc3bb8af1cee48ff668ce1cbc9edc211292c12afd3f9ee0f6e028f764\
         466b83fcaadaa1a283262fb5987d0590b1b6af809245a9ff76c84481c063375d",
    );

    let p0_raw = {
        let mut buf = pre_plain0;
        let xor_const = hexd("63113818040430305c74");
        let mut mask_bytes = Vec::with_capacity(32);
        mask_bytes.extend_from_slice(&xor_const);
        mask_bytes.resize(32, 0);
        for (a, b) in mask32.iter().zip(mask_bytes.iter()) {
            buf.push(a ^ b);
        }
        buf.extend_from_slice(&s_tail);
        enc_bytes(&buf)
    };

    let mut x16_dec = [0u8; 256];
    let mut x16_enc = [0u8; 256];
    let mut x16_rol1 = [0u8; 256];
    let mut x16_rol3 = [0u8; 256];
    let mut x16_ror1 = [0u8; 256];
    let mut x16_ror2 = [0u8; 256];
    let mut x16_ror3 = [0u8; 256];
    for x in 0..256usize {
        let v = x as u8;
        x16_dec[x] = (0xA7u16.wrapping_mul(x as u16).wrapping_add(0x12) & 0xFF) as u8;
        x16_enc[x] = (0x17u16.wrapping_mul(x as u16).wrapping_add(0x62) & 0xFF) as u8;
        x16_rol1[x] = v.rotate_left(1);
        x16_rol3[x] = v.rotate_left(3);
        x16_ror1[x] = v.rotate_right(1);
        x16_ror2[x] = v.rotate_right(2);
        x16_ror3[x] = v.rotate_right(3);
    }

    let (sbox, isbox, te0, te1, te2, te3, td0, td1, td2, td3) = init_aes_tables();

    let rks2_hex = [
        "31b29b5c9d67686d41c5537617db1fdf",
        "ca1cf89f44f8f89f003288ed7aa8810e",
        "ce1613ab385de60c0f4aaf8e1b3b0d0c",
        "0c0dfcc94aa9e273c59d365c6ecc8ffc",
        "db2188d2b1eb054a9337413c42fabe1c",
        "0390e0d1a3528ec7bdaba7508298646f",
        "87df18bf06032cbf154109c20453b929",
        "a2111f72075b9bb3931531d7b179fbfa",
        "cdebf0baf5445801d08d3bebb088b78a",
        "1f9d3492a21f58b419a516cc7597a4c1",
        "ea71eec5f4e297b54e98d7e7e074e645",
    ];
    let mut rk2 = [0u32; 44];
    for (i, rk) in rks2_hex.iter().enumerate() {
        let dec = hexd(rk);
        let words = unpack_u32x4(&dec);
        rk2[i * 4..i * 4 + 4].copy_from_slice(&words);
    }

    let out_hex = [
        "86d80311b708483eea138d5347271a7d1fac329bef4a26df0b518393664e6920\
         fba909b5363bba4babfde59a77aae8ca749d735a21af3f942bbe42b2a47b751e\
         5de3d9198a248c54419fe734db80896dfc918bbd2d0787bba167a6458e59d7c9\
         25ccc89ed6cf92cb4c9800e98829f730c3a87e04156c55edf2c4432e35c52876\
         619922cd6a392ad06f44b30c8133ff027864f957f540d29612e4725f10795bf8\
         8ffee10aeb2cb105da2f38c12306625cc77fb8c6a03d1682de6b17181b5885a3\
         f3ad52493790ae149cb063e6c2f0dc3ab91d0e01bcb66895b47ad5d1fa4fa77c\
         f4e00f97eed46ec03c46ec5e700d504de2f6ce8431561ca2bff1656071ddd3a5",
        "6fb3afcb3606f2cc8081dce4ebd490c29869bf14022dc043899e8e0918d8b524\
         7092bcc3f9e9eea0f325a6319d1bef1a738de5bd5404aa00e07213ed6a16b762\
         858375942b1d3f2158a1dd0f0163b2885630e2ca50d1657dcdfcf4076c0cba29\
         87f5b8449135fae39c4fa7399ad9527199dec5c13dd061ea964de75e9b23683a\
         5b3efdfe1159a917bef82ff02641b1b60b516ea5d54997e832a3acf7840a154b\
         a89fc40e20db5d1947791ef177b47e95cec8dfec4a3be15a05cf746b5f46b976\
         d72a57c9fb4866278c037b0d127c6da43745d6101c088b1f67b055422238d360\
         34825340ab2cad335cf64c3ce6da7a288ac6a2bb8f4e78ae649386ff2ed27fc7",
        "e80307cd65956febe952c65e249b42813c9958bd8d2ffe2e77aa167e967f4b62\
         c0a5beb3c3bce1ed5669056cf3f8405c4dd65433513bef83ab531c08170f9c31\
         f2486e43b11d938476da1f5a6079ce80d11a34b99e100a49874f00a84547e398\
         c98b46ad1b3e2026b8d50241122dd3ecddc423a1182b39e46178220bf1305b66\
         9f37c1908c9a0992a4d9fa75e585afc8dff7b5b767b27450e7d2c7c58f3594a2\
         b44c0e68d0d8bbeef064ff2189369728f9f5a64e197b3a2aa9bfc214e206383f\
         ccf4dccb2c9d0d635711136dd7db7388825f6a1e707a71cf04ba3db615fd29fb\
         a0015dfcdecae07cd432278e0cac4a86b07255446b5991aea7ea7d8aa3e625f6",
        "55f4cca08e843282f235ec958322c137ace3e12dfd5860150f6faf439d698c13\
         f76224f6d311da5f5c94045917b451f3863fd7bd1c5a4d2ee8ae561dfce0e767\
         c37bdb6e0ef8c24503934a7c5d682548a62134e9e23cc43a4b8ff581aa99b679\
         912338736d0aa9f0ffd49ebb069c7047897144dd72d12bcdc56a540205d5eeb1\
         27887d9a6c31d90b6bfb1801c7cf418a0740332ab846ed9f2f193e5242610cd6\
         fe4975e6eade09a864ba36f9a3bc1650ce30b2adbf4f90b3eb63148574c0b91f\
         986508391000c85378c9a25bc69228faef3b877a809657df4cdca17e128da7a5\
         b7a42c7fab268b4e1a9be4b077d829be5e76d2e51b97cbcaf11ed03db520660d",
    ];
    let mut out_tab = [[0u8; 256]; 4];
    for (i, s) in out_hex.iter().enumerate() {
        let dec = hexd(s);
        out_tab[i].copy_from_slice(&dec);
    }

    let h0 = invert_byte_table(&out_tab[3]);
    let h1 = invert_byte_table(&out_tab[2]);
    let h2 = invert_byte_table(&out_tab[1]);
    let h3 = invert_byte_table(&out_tab[0]);
    let c_pre = [rk2[40], rk2[41], rk2[42], rk2[43]];

    let mut rk_b = [[0u32; 4]; 10];
    let mut idx = 0usize;
    let mut r = 36usize;
    while r > 0 {
        rk_b[idx] = [
            inv_mix_column_word(rk2[r]),
            inv_mix_column_word(rk2[r + 1]),
            inv_mix_column_word(rk2[r + 2]),
            inv_mix_column_word(rk2[r + 3]),
        ];
        idx += 1;
        r -= 4;
    }
    rk_b[9] = [rk2[0], rk2[1], rk2[2], rk2[3]];

    Tables {
        p0_raw,
        inr_mask,
        x_iv,
        h2_mac_key,
        x439_key1,
        k26,
        x16_b_init,
        x16_c_init,
        x16_t_dec,
        x16_dec,
        x16_enc,
        x16_rol1,
        x16_rol3,
        x16_ror1,
        x16_ror2,
        x16_ror3,
        sbox,
        isbox,
        te0,
        te1,
        te2,
        te3,
        td0,
        td1,
        td2,
        td3,
        out_tab,
        rk2,
        h0,
        h1,
        h2,
        h3,
        c_pre,
        rk_b,
    }
}

#[allow(clippy::too_many_arguments)]
fn aes128_enc_words(
    t: &Tables,
    mut s0: u32,
    mut s1: u32,
    mut s2: u32,
    mut s3: u32,
    rk: &[u32],
) -> (u32, u32, u32, u32) {
    let (te0, te1, te2, te3, sb) = (&t.te0, &t.te1, &t.te2, &t.te3, &t.sbox);
    s0 ^= rk[0];
    s1 ^= rk[1];
    s2 ^= rk[2];
    s3 ^= rk[3];
    let mut r = 4usize;
    while r < 40 {
        let t0 = te0[(s0 >> 24) as usize]
            ^ te1[((s1 >> 16) & 0xFF) as usize]
            ^ te2[((s2 >> 8) & 0xFF) as usize]
            ^ te3[(s3 & 0xFF) as usize]
            ^ rk[r];
        let t1 = te0[(s1 >> 24) as usize]
            ^ te1[((s2 >> 16) & 0xFF) as usize]
            ^ te2[((s3 >> 8) & 0xFF) as usize]
            ^ te3[(s0 & 0xFF) as usize]
            ^ rk[r + 1];
        let t2 = te0[(s2 >> 24) as usize]
            ^ te1[((s3 >> 16) & 0xFF) as usize]
            ^ te2[((s0 >> 8) & 0xFF) as usize]
            ^ te3[(s1 & 0xFF) as usize]
            ^ rk[r + 2];
        let t3 = te0[(s3 >> 24) as usize]
            ^ te1[((s0 >> 16) & 0xFF) as usize]
            ^ te2[((s1 >> 8) & 0xFF) as usize]
            ^ te3[(s2 & 0xFF) as usize]
            ^ rk[r + 3];
        s0 = t0;
        s1 = t1;
        s2 = t2;
        s3 = t3;
        r += 4;
    }
    let t0 = ((sb[(s0 >> 24) as usize] as u32) << 24)
        | ((sb[((s1 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((sb[((s2 >> 8) & 0xFF) as usize] as u32) << 8)
        | sb[(s3 & 0xFF) as usize] as u32;
    let t1 = ((sb[(s1 >> 24) as usize] as u32) << 24)
        | ((sb[((s2 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((sb[((s3 >> 8) & 0xFF) as usize] as u32) << 8)
        | sb[(s0 & 0xFF) as usize] as u32;
    let t2 = ((sb[(s2 >> 24) as usize] as u32) << 24)
        | ((sb[((s3 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((sb[((s0 >> 8) & 0xFF) as usize] as u32) << 8)
        | sb[(s1 & 0xFF) as usize] as u32;
    let t3 = ((sb[(s3 >> 24) as usize] as u32) << 24)
        | ((sb[((s0 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((sb[((s1 >> 8) & 0xFF) as usize] as u32) << 8)
        | sb[(s2 & 0xFF) as usize] as u32;
    (t0 ^ rk[40], t1 ^ rk[41], t2 ^ rk[42], t3 ^ rk[43])
}

fn x408_derive_eff_key_words(t: &Tables, key: &[u8]) -> [u32; 4] {
    let (h0, h1, h2, h3) = (&t.h0, &t.h1, &t.h2, &t.h3);
    let wa = ((h0[key[2] as usize] as u32) << 24)
        | ((h1[key[10] as usize] as u32) << 16)
        | ((h2[key[9] as usize] as u32) << 8)
        | h3[key[5] as usize] as u32;
    let wb = ((h0[key[15] as usize] as u32) << 24)
        | ((h1[key[8] as usize] as u32) << 16)
        | ((h2[key[3] as usize] as u32) << 8)
        | h3[key[1] as usize] as u32;
    let wc = ((h0[key[13] as usize] as u32) << 24)
        | ((h1[key[6] as usize] as u32) << 16)
        | ((h2[key[12] as usize] as u32) << 8)
        | h3[key[7] as usize] as u32;
    let wd = ((h0[key[11] as usize] as u32) << 24)
        | ((h1[key[4] as usize] as u32) << 16)
        | ((h2[key[0] as usize] as u32) << 8)
        | h3[key[14] as usize] as u32;

    let (c0, c1, c2, c3) = (t.c_pre[0], t.c_pre[1], t.c_pre[2], t.c_pre[3]);
    let mut s0 = wa ^ wc ^ wd ^ c0;
    let mut s1 = wa ^ c1;
    let mut s2 = wb ^ wc ^ wd ^ c2;
    let mut s3 = wa ^ wb ^ wc ^ c3;

    let (td0, td1, td2, td3) = (&t.td0, &t.td1, &t.td2, &t.td3);
    for rk in &t.rk_b[..9] {
        let t0 = td0[(s0 >> 24) as usize]
            ^ td1[((s3 >> 16) & 0xFF) as usize]
            ^ td2[((s2 >> 8) & 0xFF) as usize]
            ^ td3[(s1 & 0xFF) as usize]
            ^ rk[0];
        let t1 = td0[(s1 >> 24) as usize]
            ^ td1[((s0 >> 16) & 0xFF) as usize]
            ^ td2[((s3 >> 8) & 0xFF) as usize]
            ^ td3[(s2 & 0xFF) as usize]
            ^ rk[1];
        let t2 = td0[(s2 >> 24) as usize]
            ^ td1[((s1 >> 16) & 0xFF) as usize]
            ^ td2[((s0 >> 8) & 0xFF) as usize]
            ^ td3[(s3 & 0xFF) as usize]
            ^ rk[2];
        let t3 = td0[(s3 >> 24) as usize]
            ^ td1[((s2 >> 16) & 0xFF) as usize]
            ^ td2[((s1 >> 8) & 0xFF) as usize]
            ^ td3[(s0 & 0xFF) as usize]
            ^ rk[3];
        s0 = t0;
        s1 = t1;
        s2 = t2;
        s3 = t3;
    }

    let isb = &t.isbox;
    let rk = &t.rk_b[9];
    let y0 = (((isb[(s0 >> 24) as usize] as u32) << 24)
        | ((isb[((s3 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((isb[((s2 >> 8) & 0xFF) as usize] as u32) << 8)
        | isb[(s1 & 0xFF) as usize] as u32)
        ^ rk[0];
    let y1 = (((isb[(s1 >> 24) as usize] as u32) << 24)
        | ((isb[((s0 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((isb[((s3 >> 8) & 0xFF) as usize] as u32) << 8)
        | isb[(s2 & 0xFF) as usize] as u32)
        ^ rk[1];
    let y2 = (((isb[(s2 >> 24) as usize] as u32) << 24)
        | ((isb[((s1 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((isb[((s0 >> 8) & 0xFF) as usize] as u32) << 8)
        | isb[(s3 & 0xFF) as usize] as u32)
        ^ rk[2];
    let y3 = (((isb[(s3 >> 24) as usize] as u32) << 24)
        | ((isb[((s2 >> 16) & 0xFF) as usize] as u32) << 16)
        | ((isb[((s1 >> 8) & 0xFF) as usize] as u32) << 8)
        | isb[(s0 & 0xFF) as usize] as u32)
        ^ rk[3];
    [y0, y1 ^ y2 ^ y3, y0 ^ y2 ^ y3, y0 ^ y1 ^ y2]
}

/// Parse a 16-byte-aligned sbsync plaintext into its TLV value list.
pub fn parse_sbsync_tlvs(sbsync_plain: &[u8]) -> Result<Vec<Vec<u8>>> {
    let pt = sbsync_plain;
    if pt.len() < 16 || pt.len() % 16 != 0 {
        return Err(Error::new("expected 16-byte-aligned sbsync plaintext"));
    }
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut off = 0usize;
    while off < pt.len() {
        if off + 16 > pt.len() {
            return Err(Error::new("truncated sbsync TLV"));
        }
        let plen = u32::from_be_bytes([pt[off + 8], pt[off + 9], pt[off + 10], pt[off + 11]]) as usize;
        let vlen = u32::from_be_bytes([pt[off + 12], pt[off + 13], pt[off + 14], pt[off + 15]]) as usize;
        let end = match off.checked_add(16).and_then(|v| v.checked_add(plen)) {
            Some(v) if v <= pt.len() => v,
            _ => return Err(Error::new("invalid sbsync TLV lengths")),
        };
        if vlen > plen {
            return Err(Error::new("invalid sbsync TLV lengths"));
        }
        out.push(pt[off + 16..off + 16 + vlen].to_vec());
        off = end;
    }
    if off != pt.len() || out.len() < 9 {
        return Err(Error::new("invalid sbsync TLV layout"));
    }
    Ok(out)
}

/// Build the 256-byte Traw table exactly as libCoreFP does.
///
/// Native order: decode-domain XOR mid18[0:18], raw-byte addition of the
/// K26 delta over bytes 0..25, then decode-domain XOR tlv8[0:48]; bytes
/// 48..255 stay at the static libCoreFP table values.
pub fn traw_from_sbsync(sbsync_plain: &[u8], mid18: &[u8]) -> Result<Vec<u8>> {
    if mid18.len() != 18 {
        return Err(Error::new("mid18 must be 18 bytes"));
    }
    let t = tables();
    let tlvs = parse_sbsync_tlvs(sbsync_plain)?;
    let tlv8 = &tlvs[8];
    if tlv8.len() < 48 {
        return Err(Error::new("sbsync TLV#8 too short"));
    }
    let mut table = t.p0_raw.clone();
    for i in 0..18 {
        table[i] = enc_byte(dec_byte(table[i]) ^ mid18[i]);
    }
    for i in 0..26 {
        table[i] = table[i].wrapping_add(t.k26[i]);
    }
    for i in 0..48 {
        table[i] = enc_byte(dec_byte(table[i]) ^ tlv8[i]);
    }
    Ok(table)
}

/// Run the lifted X16 preparation slice on a 256-byte Traw table.
pub fn x16_from_traw(traw: &[u8]) -> Result<Vec<u8>> {
    if traw.len() != 256 {
        return Err(Error::new("traw must be 256 bytes"));
    }
    let t = tables();
    let data = traw;
    let dec = &t.x16_dec;
    let rol1 = &t.x16_rol1;
    let rol3 = &t.x16_rol3;
    let ror1 = &t.x16_ror1;
    let ror2 = &t.x16_ror2;
    let ror3 = &t.x16_ror3;

    // Stage 1: Tile and decode bytes 0..25 into 319-byte state A
    let mut head26 = [0u8; 26];
    for i in 0..26 {
        head26[i] = dec[data[i] as usize];
    }
    let mut a = [0u8; 319];
    for i in 0..319 {
        a[i] = head26[i % 26];
    }

    // Stage 2: 1276-step lagged ARX diffusion over A (uint32-wrapped lags mod 319)
    for i in 0..1276usize {
        let i0 = i % 319;
        let i1 = (i as u32).wrapping_sub(13) as usize % 319;
        let i2 = (i as u32).wrapping_sub(57) as usize % 319;
        let i3 = (i as u32).wrapping_sub(155) as usize % 319;
        let v = (a[i0] ^ rol3[a[i1] as usize])
            .wrapping_add(ror3[a[i2] as usize])
            .wrapping_sub(ror1[a[i3] as usize]);
        a[i0] = v;
    }

    // Stage 3: Straight-line cross-mixing across A (319B), B (64B), C (64B), T (64B)
    let mut b = [0u8; 64];
    b.copy_from_slice(&t.x16_b_init);
    let mut c = [0u8; 64];
    c.copy_from_slice(&t.x16_c_init);
    let tt = &t.x16_t_dec;

    let l0 = c[(a[102] & 0x3F) as usize];
    c[14] ^= maj(
        c[12],
        l0.wrapping_mul(l0),
        ((!c[24]) & 0x3C) | (c[24] & 0x6B),
    );

    b[59] = b[59].wrapping_sub(maj(maj(c[33], b[5], 0x3B), b[27], 0x11));

    let l1 = b[(a[152] & 0x3F) as usize];
    let l2 = tt[(a[38] & 0x3F) as usize];
    a[117] ^= l2.wrapping_mul(0x3C).wrapping_add(mod_pow(l1, 3));
    c[20] = c[20].wrapping_add(b[15]);
    a[190] ^= 0x29;
    b[60] = b[60].wrapping_sub(mux(b[14], a[108], maj(b[33], c[6], 0x01)));
    a[2] = mod_pow(c[25], 4);
    c[56] = c[56].wrapping_add(0x3C);
    b[37] = 0x83;

    let l3 = b[(a[102] & 0x3F) as usize];
    b[18] ^= (c[25] & 0x1E) ^ (mux(c[11], l3, a[152]) & 0xE1);

    let l4 = tt[(a[254] & 0x3F) as usize];
    b[62] = b[62]
        .wrapping_sub(l4.wrapping_add(4) & 0x3C)
        .wrapping_add(0xC0);
    c[15] = a[45];
    a[186] = mux(b[12], b[33] ^ 0xD2, rol8z(0x48, a[116]));
    c[1] = mod_pow(ror8z(0x59, a[254]), 3);

    let l5 = b[(a[69] & 0x3F) as usize];
    c[60] = c[60].wrapping_add(ror8z(l5, c[60]) | 0x28);
    b[30] = 0x06;

    let l6 = tt[(a[82] & 0x3F) as usize];
    b[59] ^= c[33];

    let l7 = tt[(b[60] & 0x3F) as usize];
    c[59] ^= l7.wrapping_mul(l7);

    let l8 = b[(a[236] & 0x3F) as usize];
    let l9 = c[(a[117] & 0x3F) as usize];
    let l10 = tt[(l9 & 0x3F) as usize];
    let l11 = c[(a[233] & 0x3F) as usize];
    b[55] = b[55].wrapping_add(l11.wrapping_mul(153));

    let l12 = tt[(a[157] & 0x3F) as usize];
    let l13 = b[(a[185] & 0x3F) as usize];
    b[2] = ((l13 & 0x37) | (a[155] & 0xC8)).wrapping_mul(ror8z(0x61, l12));

    let l14 = tt[(a[26] & 0x3F) as usize];
    c[54] ^= maj(l14, b[42], 0xB4) | (a[199] & 0xF6) | 0x08;

    let l15 = b[(a[36] & 0x3F) as usize];
    c[58] = ((l15 ^ 0x06) & 0x06).wrapping_add(0x62);

    let l16 = b[(a[21] & 0x3F) as usize];
    a[115] ^= l16;

    let l17 = b[(a[125] & 0x3F) as usize];
    a[57] ^= maj(a[32], l17, 0xCF).wrapping_add(0x3C);

    let l18 = c[(a[190] & 0x3F) as usize];
    a[108] ^= rol8(l18, 4);

    let l19 = b[(a[149] & 0x3F) as usize];
    c[7] = a[141] | rol8z(0xCF, l19) | 0x7B;
    c[20] ^= (a[244].wrapping_add(0x29) & 0x5A) ^ 0x21;

    let l20 = b[(a[82] & 0x3F) as usize];
    let m218 = maj(a[218], b[28], 0x8E);
    a[234] = a[234].wrapping_sub(maj(
        (l20 & 0x50) | (c[15] & 0xAF),
        maj(m218, b[16], l6 ^ 0xE1),
        0xDC,
    ));

    let l21 = c[(a[215] & 0x3F) as usize];
    b[42] ^= (maj(l21 | 0x80, b[15], 0x54) & 0xF4) | 0x09;

    let l22 = c[(a[16] & 0x3F) as usize];
    c[0] = 0x3C;

    let l23 = c[(((l6 ^ 0x42) & 0x3F) ^ 0x23) as usize];
    b[20] = maj(l23, c[15] ^ 0xCF, 0xF6);
    b[32] = c[33] / 5;

    let l24 = b[(a[104] & 0x3F) as usize];
    b[24] ^= l24 >> 1;

    let l25 = c[(a[32] & 0x3F) as usize];
    let l26 = c[(a[232] & 0x3F) as usize];
    b[13] = b[13].wrapping_sub((c[15] / 3) | l26);
    a[211] ^= a[251];

    let l27 = c[(a[158] & 0x3F) as usize];
    let m10 = maj(l10, c[21], (a[100] & 0xCC) ^ 0x11) ^ 0x3C;
    let m29 = maj(a[29], a[216] << 1, m10);
    let l28 = tt[(m29.wrapping_add(0x3C) & 0x3F) as usize];
    let l29 = b[(a[123] & 0x3F) as usize];
    let l30 = b[(a[113] & 0x3F) as usize];
    let l31 = tt[(((l8 & 0xF6) ^ 0x19) & 0x37) as usize];
    c[23] = c[23].wrapping_sub((l31 | l30) / 3);

    let l32 = b[(a[241] & 0x3F) as usize];
    let l33 = tt[(a[1] & 0x3F) as usize];
    let l34 = b[(a[26] & 0x3F) as usize];
    c[31] = c[31].wrapping_sub(mux(b[49], maj(l33, l32, 0x12), l34.wrapping_mul(3)));

    let m8 = (l8 & 0xF6) ^ 0x51;
    b[50] ^= mod_pow(maj(a[183], m8, 0x59), 2);

    let l35 = b[((c[15] ^ 0x0F) & 0x3F) as usize];
    a[217] = l35 / 5;
    a[253] = a[253].wrapping_sub(a[98] / 10);
    a[94] ^= c[15] & 0x20;

    let l36 = tt[(a[62] & 0x3F) as usize];
    let l37 = tt[(a[229] & 0x3F) as usize];
    let l38 = c[((c[15] ^ 0x0F) & 0x0F) as usize];

    let t_s10 = (l28.wrapping_mul(3) & 0x82) | (rol8(l27, 5) & 0x7D);

    let mut s: [u8; 16] = [
        (l6 ^ 0xE1).wrapping_add(0x97),
        mux(b[44], 0xB4, l22).wrapping_add(0x78),
        a[156]
            .wrapping_add(c[25])
            .wrapping_sub(mod_pow(a[168], 3))
            .wrapping_add(0x97),
        0x66,
        0x78,
        0u8.wrapping_sub(l36)
            .wrapping_add(rol8z(
                ((a[55].wrapping_add(0xF0)) & 0x0A) | (m8 & 0xF5),
                b[33].wrapping_sub(l29),
            ))
            .wrapping_add(0xA9)
            .wrapping_add(c[15] ^ 0xCF),
        a[215].wrapping_add(0x78),
        m218.wrapping_add(0xCD),
        maj(l38 << 1, m8, 0xC0)
            .wrapping_add(((a[229] ^ 0xFF) / 5) ^ 0x59)
            .wrapping_add(l25 & 0x46)
            .wrapping_add(0x78),
        m29.wrapping_add(0x04).wrapping_add(m8),
        0x22u8.wrapping_sub(t_s10),
        (((l37 & 0xB9) | (rol8z(0xEF, m218) & 0x46)) ^ 0x3C).wrapping_add(0x21),
        0x5D,
        0x04u8.wrapping_add((!c[15]) & 0xCF),
        0x5D,
        m10.wrapping_add(0x21),
    ];

    // Stage 4: Fold B, C, A into S, finalize with 256-step ARX-XOR, and re-encode
    for i in 0..64 {
        s[i & 15] ^= b[i] ^ c[i];
    }
    for i in 0..319 {
        s[i & 15] ^= a[i];
    }
    for i in 0..256usize {
        let idx = i & 15;
        s[idx] ^= rol1[s[i.wrapping_sub(7) & 15] as usize]
            ^ ror2[s[i.wrapping_sub(37) & 15] as usize]
            ^ ror3[s[i.wrapping_sub(177) & 15] as usize];
    }

    let enc = &t.x16_enc;
    Ok(s.iter().map(|&x| enc[x as usize]).collect())
}

/// Run the lifted 439570 key transform on a 16-byte inr value.
pub fn run439(inr: &[u8]) -> Result<Vec<u8>> {
    if inr.len() != 16 {
        return Err(Error::new("inr must be 16 bytes"));
    }
    let t = tables();
    // Stage 1: AES-128 under _X439_KEY1
    let enc = aes128_ecb_encrypt(&t.x439_key1, inr)?;
    let w = unpack_u32x4(&enc);
    let (w0, w1, w2, w3) = (w[0], w[1], w[2], w[3]);

    // Stage 2: 4-column linear bridge
    let b0 = w0;
    let b1 = w0 ^ w1 ^ w2;
    let b2 = w1 ^ w2 ^ w3;
    let b3 = w0 ^ w1 ^ w3;

    // Stage 3: 10-round AES under recovered round keys _X439_RK2
    let (c0, c1, c2, c3) = aes128_enc_words(t, b0, b1, b2, b3, &t.rk2);

    // Stage 4: Post-cipher 4-column linear bridge
    let y0 = c1;
    let y1 = c1 ^ c2 ^ c3;
    let y2 = c0 ^ c2 ^ c3;
    let y3 = c0 ^ c1 ^ c2;

    // Stage 5: Per-lane bijective substitution and fixed byte permutation
    let (t0, t1, t2, t3) = (&t.out_tab[0], &t.out_tab[1], &t.out_tab[2], &t.out_tab[3]);
    Ok(vec![
        t1[((y1 >> 8) & 0xFF) as usize],
        t0[(y3 & 0xFF) as usize],
        t3[(y0 >> 24) as usize],
        t1[((y3 >> 8) & 0xFF) as usize],
        t2[((y1 >> 16) & 0xFF) as usize],
        t0[(y0 & 0xFF) as usize],
        t2[((y2 >> 16) & 0xFF) as usize],
        t0[(y2 & 0xFF) as usize],
        t2[((y3 >> 16) & 0xFF) as usize],
        t1[((y0 >> 8) & 0xFF) as usize],
        t2[((y0 >> 16) & 0xFF) as usize],
        t3[(y1 >> 24) as usize],
        t1[((y2 >> 8) & 0xFF) as usize],
        t3[(y2 >> 24) as usize],
        t0[(y1 & 0xFF) as usize],
        t3[(y3 >> 24) as usize],
    ])
}

/// Run the lifted 408230 block transform on ciphertext with a 16-byte key.
pub fn decrypt_408(ciphertext: &[u8], key_y: &[u8]) -> Result<Vec<u8>> {
    if key_y.len() != 16 {
        return Err(Error::new("Y must be 16 bytes"));
    }
    if ciphertext.len() % 16 != 0 {
        return Err(Error::new("ciphertext length must be a multiple of 16"));
    }
    if ciphertext.is_empty() {
        return Ok(Vec::new());
    }
    let t = tables();
    let words = x408_derive_eff_key_words(t, key_y);
    let mut eff_key = [0u8; 16];
    for (i, w) in words.iter().enumerate() {
        eff_key[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    aes128_cbc_decrypt_nopad(&eff_key, &t.x_iv, ciphertext)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubkeybagResult {
    pub h2: Vec<u8>,
    pub h3: Vec<u8>,
    pub inr: [u8; 16],
    pub key_y: [u8; 16],
    pub xraw: Vec<u8>,
}

/// Decrypt a `00080009` subKeyBag using sbsync plaintext and account ids.
pub fn decrypt_subkeybag(
    subkeybag: &[u8],
    sbsync_plain: &[u8],
    dsid: u64,
    mid18: &[u8],
) -> Result<SubkeybagResult> {
    let bag = subkeybag;
    if bag.len() < 8 || &bag[..4] != b"\x00\x08\x00\x09" || (bag.len() - 8) % 16 != 0 {
        return Err(Error::new("invalid subKeyBag framing"));
    }
    let t = tables();
    let traw = traw_from_sbsync(sbsync_plain, mid18)?;
    let xraw = x16_from_traw(&traw)?;
    let t_plain = dec_bytes(&traw);
    let mut s_plain = dec_bytes(&xraw);
    s_plain.extend_from_slice(&t_plain[16..255]);
    let mut md5_input = Vec::with_capacity(8 + s_plain.len());
    md5_input.extend_from_slice(&dsid.to_be_bytes());
    md5_input.extend_from_slice(&s_plain);
    let digest = md5(&md5_input);
    let mut inr = [0u8; 16];
    for i in 0..16 {
        inr[i] = digest[i] ^ t.inr_mask[i];
    }
    let key_y_vec = run439(&inr)?;
    let mut key_y = [0u8; 16];
    key_y.copy_from_slice(&key_y_vec);
    let plaintext = decrypt_408(&bag[8..], &key_y)?;
    if plaintext.is_empty() {
        return Err(Error::new("invalid 408230 padding length"));
    }
    let pad = plaintext[0] as usize;
    if !(1..=plaintext.len() - 1).contains(&pad) {
        return Err(Error::new("invalid 408230 padding length"));
    }
    let h2_len = plaintext.len() - 1 - pad;
    let h2 = plaintext[1..1 + h2_len].to_vec();
    if h2.len() < 4 || &h2[..4] != b"\x00\x08\x00\x09" {
        return Err(Error::new("decrypted h2 header mismatch"));
    }
    if h2.len() < 20 {
        return Err(Error::new("h2 HMAC verification failed"));
    }
    let msg = &h2[..h2.len() - 20];
    let mac = &h2[h2.len() - 20..];
    let expected = hmac_sha1(&t.h2_mac_key, msg);
    if !constant_time_eq(&expected, mac) {
        return Err(Error::new("h2 HMAC verification failed"));
    }
    let h3 = if h2.len() >= 24 {
        h2[4..h2.len() - 20].to_vec()
    } else {
        Vec::new()
    };
    Ok(SubkeybagResult {
        h2,
        h3,
        inr,
        key_y,
        xraw,
    })
}

/// Return record2 `(x16, C384)` from h3, or `None` for partial bags.
pub fn derive_h3_account_fields(h3: &[u8], android_id: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    crate::classic_sids::derive_h3_account_fields(h3, android_id)
}
