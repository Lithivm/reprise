//! Standard AES-128 ECB/CBC (no padding) and AES-128-CMAC primitives.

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
