//! 网易云 `eapi` 请求编解码（移植自 XDflight/NeteaseMusicDownloader `ncm-api/src/crypto.rs`，AGPL-3.0）。
//!
//! 请求体 wire format（`application/x-www-form-urlencoded`）：`params=<HEX>`，其中 `<HEX>` 为
//! `AES-128-ECB/PKCS7(key = "e82ckenh8dichen8", plain)` 的大写 hex，
//! `plain = "{path}-36cd479b6b5-{json}-36cd479b6b5-{md5}"`，
//! `md5 = MD5("nobody" + path + "use" + json + "md5forencrypt")`（小写 hex）。
//! `path` 为 `/api/...` 形式，请求发往 `/eapi/...`。
//!
//! 匿名访客用户名：`base64(<id> + " " + base64(md5(id XOR key)))`，
//! XOR key 为桌面客户端 `encodeAnonymousId` 桥函数所用 `3go8&$8*3*3h0k(2)2`。

use reprise_crypto::aescrypto::{aes128_ecb_decrypt_pkcs7, aes128_ecb_encrypt_pkcs7};
use reprise_crypto::md5::md5;
use reprise_net::error::{Error, Result};

const EAPI_KEY: &[u8; 16] = b"e82ckenh8dichen8";
const EAPI_SEPARATOR: &str = "-36cd479b6b5-";
const ANONYMOUS_ID_KEY: &[u8] = b"3go8&$8*3*3h0k(2)2";

/// MD5 小写 hex。
pub fn md5_hex(data: impl AsRef<[u8]>) -> String {
    let digest = md5(data.as_ref());
    let mut out = String::with_capacity(32);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// hex 大写编码。
fn hex_upper(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        out.push_str(&format!("{byte:02X}"));
    }
    out
}

/// hex 小写解码（奇数长度/非法字符 → 干净报错）。
fn hex_decode(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(Error::new(format!("hex string has odd length: {}", text.len())));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16);
        let lo = (pair[1] as char).to_digit(16);
        let (Some(hi), Some(lo)) = (hi, lo) else {
            return Err(Error::new("invalid hex character"));
        };
        out.push((hi * 16 + lo) as u8);
    }
    Ok(out)
}

/// 构造 eapi 请求的 `params` 表单字段值（大写 hex）。
pub fn eapi_params(api_path: &str, json: &str) -> String {
    let digest = md5_hex(format!("nobody{api_path}use{json}md5forencrypt"));
    let plain = format!("{api_path}{EAPI_SEPARATOR}{json}{EAPI_SEPARATOR}{digest}");
    let cipher = aes128_ecb_encrypt_pkcs7(EAPI_KEY, plain.as_bytes())
        .expect("PKCS#7 加密不会失败");
    hex_upper(&cipher)
}

/// 解密 eapi 响应载荷（`e_r: true` 时服务端回传的原始密文）。
pub fn eapi_decrypt(cipher: &[u8]) -> Result<Vec<u8>> {
    aes128_ecb_decrypt_pkcs7(EAPI_KEY, cipher)
        .map_err(|e| Error::new(format!("eapi decrypt failed: {e}")))
}

/// 把 `params` 请求体解回 `(api_path, json, md5)` —— 用于自检编解码。
pub fn eapi_open_params(params_hex: &str) -> Result<(String, String, String)> {
    let raw = hex_decode(params_hex)?;
    let plain = String::from_utf8(eapi_decrypt(&raw)?).map_err(|e| Error::new(format!("eapi plaintext not UTF-8: {e}")))?;
    let mut parts = plain.splitn(3, EAPI_SEPARATOR);
    match (parts.next(), parts.next(), parts.next()) {
        (Some(path), Some(json), Some(digest)) => {
            Ok((path.to_owned(), json.to_owned(), digest.to_owned()))
        }
        _ => Err(Error::new("unexpected eapi plaintext layout")),
    }
}

/// base64 标准表编码（仅编码；匿名访客用户名需要，避免新增 base64 依赖）。
fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 匿名访客注册的 `username`：`base64(<id> + " " + base64(md5(id XOR key)))`。
pub fn anonymous_username(device_id: &str) -> String {
    let key_len = ANONYMOUS_ID_KEY.len();
    let xored: Vec<u8> = device_id
        .bytes()
        .enumerate()
        .map(|(i, b)| b ^ ANONYMOUS_ID_KEY[i % key_len])
        .collect();
    let digest = md5(&xored);
    base64_encode(format!("{device_id} {}", base64_encode(&digest)).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eapi_params_roundtrip() {
        // 与参考实现 roundtrip 测试同构。
        let json = r#"{"ids":"[347230]","level":"exhigh","encodeType":"flac"}"#;
        let params = eapi_params("/api/song/enhance/player/url/v1", json);
        assert!(params
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        let (path, body, digest) = eapi_open_params(&params).unwrap();
        assert_eq!(path, "/api/song/enhance/player/url/v1");
        assert_eq!(body, json);
        assert_eq!(digest, md5_hex(format!("nobody{path}use{json}md5forencrypt")));
    }

    #[test]
    fn anonymous_username_layout() {
        // base64 解码（测试内手工实现，避免依赖）。
        fn b64_decode(text: &str) -> Vec<u8> {
            const REV: [i32; 128] = {
                let mut t = [-1i32; 128];
                let mut i = 0;
                while i < 64 {
                    let c = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[i];
                    t[c as usize] = i as i32;
                    i += 1;
                }
                t
            };
            let mut out = Vec::new();
            let mut acc = 0u32;
            let mut bits = 0;
            for c in text.bytes() {
                if c == b'=' {
                    break;
                }
                acc = (acc << 6) | REV[c as usize] as u32;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((acc >> bits) as u8);
                }
            }
            out
        }
        let name = anonymous_username("0123456789ABCDEF0123456789ABCDEF");
        let decoded = String::from_utf8(b64_decode(&name)).unwrap();
        let (id, digest) = decoded.split_once(' ').unwrap();
        assert_eq!(id, "0123456789ABCDEF0123456789ABCDEF");
        assert_eq!(b64_decode(digest).len(), 16, "an MD5 digest");
        assert_eq!(
            name,
            anonymous_username("0123456789ABCDEF0123456789ABCDEF"),
            "deterministic"
        );
    }

    #[test]
    fn md5_known_vectors() {
        assert_eq!(md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn base64_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn hex_decode_errors() {
        assert!(hex_decode("abc").is_err()); // 奇数长度
        assert!(hex_decode("zz").is_err()); // 非法字符
        assert_eq!(hex_decode("0A1b").unwrap(), vec![0x0A, 0x1b]);
    }
}