//! Standard AES-128 ECB/CBC (no padding), PKCS#7 填充包装与 AES-128-CMAC 基元。

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use aes::Aes256;

use crate::error::{Error, Result};

pub const BLOCK: usize = 16;

pub fn aes128_ecb_encrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut buf = GenericArray::clone_from_slice(block);
    cipher.encrypt_block(&mut buf);
    buf.into()
}

pub fn aes128_ecb_decrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut buf = GenericArray::clone_from_slice(block);
    cipher.decrypt_block(&mut buf);
    buf.into()
}

fn check_ecb(data: &[u8]) -> Result<()> {
    if data.is_empty() || data.len() % BLOCK != 0 {
        return Err(Error::new(format!(
            "ECB data length must be a positive multiple of 16, got {}",
            data.len()
        )));
    }
    Ok(())
}

pub fn aes128_ecb_encrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    check_ecb(data)?;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let block: [u8; 16] = chunk.try_into().expect("chunk is 16 bytes");
        out.extend_from_slice(&aes128_ecb_encrypt_block(key, &block));
    }
    Ok(out)
}

pub fn aes128_ecb_decrypt(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    check_ecb(data)?;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let block: [u8; 16] = chunk.try_into().expect("chunk is 16 bytes");
        out.extend_from_slice(&aes128_ecb_decrypt_block(key, &block));
    }
    Ok(out)
}

/// PKCS#7 填充（块长 16）：补 n = 16 - (len % 16) 个值为 n 的字节（网易云 eapi 等使用）。
pub fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let n = BLOCK - (data.len() % BLOCK);
    let mut out = Vec::with_capacity(data.len() + n);
    out.extend_from_slice(data);
    out.resize(data.len() + n, n as u8);
    out
}

/// PKCS#7 去填充：校验填充字节合法，非法时干净报错（不 panic）。
pub fn pkcs7_unpad(data: &[u8]) -> Result<Vec<u8>> {
    if data.is_empty() || data.len() % BLOCK != 0 {
        return Err(Error::new(format!(
            "PKCS#7 data length must be a positive multiple of 16, got {}",
            data.len()
        )));
    }
    let n = *data.last().expect("non-empty") as usize;
    if n == 0 || n > BLOCK || n > data.len() {
        return Err(Error::new(format!("invalid PKCS#7 padding byte {n}")));
    }
    let pad = &data[data.len() - n..];
    if !pad.iter().all(|&b| b as usize == n) {
        return Err(Error::new("invalid PKCS#7 padding bytes"));
    }
    Ok(data[..data.len() - n].to_vec())
}

/// AES-128-ECB + PKCS#7 填充加密。
pub fn aes128_ecb_encrypt_pkcs7(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    aes128_ecb_encrypt(key, &pkcs7_pad(data))
}

/// AES-128-ECB + PKCS#7 填充解密（填充非法 → 干净报错）。
pub fn aes128_ecb_decrypt_pkcs7(key: &[u8; 16], data: &[u8]) -> Result<Vec<u8>> {
    pkcs7_unpad(&aes128_ecb_decrypt(key, data)?)
}

fn check_cbc(key_len: usize, iv_len: usize, data: &[u8]) -> Result<()> {
    if key_len != 16 {
        return Err(Error::new(format!(
            "AES-128 key must be 16 bytes, got {key_len}"
        )));
    }
    if iv_len != BLOCK {
        return Err(Error::new(format!(
            "AES-128-CBC IV must be 16 bytes, got {iv_len}"
        )));
    }
    if data.is_empty() || data.len() % BLOCK != 0 {
        return Err(Error::new(format!(
            "CBC data length must be a positive multiple of 16, got {}",
            data.len()
        )));
    }
    Ok(())
}

/// Raw AES-128-CBC encryption with no padding (input must already be 16-byte aligned).
pub fn aes128_cbc_encrypt_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    check_cbc(key.len(), iv.len(), data)?;
    let key: [u8; 16] = key.try_into().expect("key length checked");
    let mut prev: [u8; 16] = iv.try_into().expect("iv length checked");
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let mut block = [0u8; 16];
        for i in 0..BLOCK {
            block[i] = chunk[i] ^ prev[i];
        }
        prev = aes128_ecb_encrypt_block(&key, &block);
        out.extend_from_slice(&prev);
    }
    Ok(out)
}

/// Raw AES-128-CBC decryption with no padding (ciphertext must be 16-byte aligned).
pub fn aes128_cbc_decrypt_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    check_cbc(key.len(), iv.len(), data)?;
    let key: [u8; 16] = key.try_into().expect("key length checked");
    let mut prev: [u8; 16] = iv.try_into().expect("iv length checked");
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let ct: [u8; 16] = chunk.try_into().expect("chunk is 16 bytes");
        let decrypted = aes128_ecb_decrypt_block(&key, &ct);
        for i in 0..BLOCK {
            out.push(decrypted[i] ^ prev[i]);
        }
        prev = ct;
    }
    Ok(out)
}

fn dbl(block: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let mut carry = 0u8;
    for i in (0..16).rev() {
        out[i] = (block[i] << 1) | carry;
        carry = block[i] >> 7;
    }
    if block[0] & 0x80 != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// AES-128-CMAC (RFC 4493).
pub fn aes128_cmac(key: &[u8; 16], msg: &[u8]) -> [u8; 16] {
    let l = aes128_ecb_encrypt_block(key, &[0u8; 16]);
    let k1 = dbl(&l);
    let k2 = dbl(&k1);

    let mut blocks: Vec<[u8; 16]> = msg
        .chunks(BLOCK)
        .map(|chunk| {
            let mut b = [0u8; 16];
            b[..chunk.len()].copy_from_slice(chunk);
            b
        })
        .collect();
    if blocks.is_empty() {
        blocks.push([0u8; 16]);
    }
    let complete = !msg.is_empty() && msg.len() % BLOCK == 0;
    let n = blocks.len();
    let last: [u8; 16] = {
        let last = blocks.last_mut().expect("at least one block");
        if complete {
            for i in 0..BLOCK {
                last[i] ^= k1[i];
            }
        } else {
            last[len_remainder(msg)] = 0x80;
            for i in 0..BLOCK {
                last[i] ^= k2[i];
            }
        }
        *last
    };

    let mut x = [0u8; 16];
    for block in &blocks[..n - 1] {
        for i in 0..BLOCK {
            x[i] ^= block[i];
        }
        x = aes128_ecb_encrypt_block(key, &x);
    }
    for i in 0..BLOCK {
        x[i] ^= last[i];
    }
    aes128_ecb_encrypt_block(key, &x)
}

fn len_remainder(msg: &[u8]) -> usize {
    let rem = msg.len() % BLOCK;
    if rem == 0 {
        0
    } else {
        rem
    }
}

fn aes256_ecb_decrypt_block(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut buf = GenericArray::clone_from_slice(block);
    cipher.decrypt_block(&mut buf);
    buf.into()
}

fn aes256_ecb_encrypt_block(key: &[u8; 32], block: &[u8; 16]) -> [u8; 16] {
    let cipher = Aes256::new(GenericArray::from_slice(key));
    let mut buf = GenericArray::clone_from_slice(block);
    cipher.encrypt_block(&mut buf);
    buf.into()
}

fn check_cbc256(key_len: usize, iv_len: usize, data: &[u8]) -> Result<()> {
    if key_len != 32 {
        return Err(Error::new(format!(
            "AES-256 key must be 32 bytes, got {key_len}"
        )));
    }
    if iv_len != BLOCK {
        return Err(Error::new(format!(
            "AES-256-CBC IV must be 16 bytes, got {iv_len}"
        )));
    }
    if data.is_empty() || data.len() % BLOCK != 0 {
        return Err(Error::new(format!(
            "CBC data length must be a positive multiple of 16, got {}",
            data.len()
        )));
    }
    Ok(())
}

/// Raw AES-256-CBC decryption with no padding (ciphertext must be 16-byte aligned).
pub fn aes256_cbc_decrypt_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    check_cbc256(key.len(), iv.len(), data)?;
    let key: [u8; 32] = key.try_into().expect("key length checked");
    let mut prev: [u8; 16] = iv.try_into().expect("iv length checked");
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let ct: [u8; 16] = chunk.try_into().expect("chunk is 16 bytes");
        let decrypted = aes256_ecb_decrypt_block(&key, &ct);
        for i in 0..BLOCK {
            out.push(decrypted[i] ^ prev[i]);
        }
        prev = ct;
    }
    Ok(out)
}

/// Raw AES-256-CBC encryption with no padding (input must be 16-byte aligned).
pub fn aes256_cbc_encrypt_nopad(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    check_cbc256(key.len(), iv.len(), data)?;
    let key: [u8; 32] = key.try_into().expect("key length checked");
    let mut prev: [u8; 16] = iv.try_into().expect("iv length checked");
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks_exact(BLOCK) {
        let mut block = [0u8; 16];
        for i in 0..BLOCK {
            block[i] = chunk[i] ^ prev[i];
        }
        prev = aes256_ecb_encrypt_block(&key, &block);
        out.extend_from_slice(&prev);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkcs7_pad_known_vectors() {
        // 空输入补满一个块（16 × 0x10）。
        assert_eq!(pkcs7_pad(b""), vec![0x10; 16]);
        // 整块输入（16 字节）也补一个完整块：经典 PKCS#7 向量。
        let padded = pkcs7_pad(b"YELLOW SUBMARINE");
        assert_eq!(padded.len(), 32);
        assert_eq!(&padded[16..], &[0x10; 16]);
        // 12 字节输入补 4 × 0x04；20 字节输入补 12 × 0x0c（填充值 = 填充长度 n）。
        let padded = pkcs7_pad(b"0123456789ab");
        assert_eq!(padded.len(), 16);
        assert_eq!(&padded[12..], &[0x04; 4]);
        let padded = pkcs7_pad(b"0123456789abcdefghij");
        assert_eq!(padded.len(), 32);
        assert_eq!(&padded[20..], &[0x0c; 12]);
    }

    #[test]
    fn pkcs7_roundtrip_and_unpad_errors() {
        for len in [0usize, 1, 15, 16, 17, 31, 32, 100] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            assert_eq!(pkcs7_unpad(&pkcs7_pad(&data)).unwrap(), data);
        }
        // 非法填充：末字节越界 / 填充字节不一致 / 空输入 / 非整块。
        assert!(pkcs7_unpad(&[0u8; 16]).is_err());
        let mut bad = pkcs7_pad(b"hello");
        bad[15] = 0x05;
        assert!(pkcs7_unpad(&bad).is_err());
        assert!(pkcs7_unpad(&[]).is_err());
        assert!(pkcs7_unpad(&[1u8; 15]).is_err());
    }

    #[test]
    fn ecb_pkcs7_roundtrip() {
        let key = [7u8; 16];
        let plain = b"netease eapi params payload";
        let cipher = aes128_ecb_encrypt_pkcs7(&key, plain).unwrap();
        assert_eq!(cipher.len() % 16, 0);
        assert_eq!(aes128_ecb_decrypt_pkcs7(&key, &cipher).unwrap(), plain);
        // 错误密钥解密 → 填充校验干净报错（不 panic）。
        assert!(aes128_ecb_decrypt_pkcs7(&[8u8; 16], &cipher).is_err());
    }
}
