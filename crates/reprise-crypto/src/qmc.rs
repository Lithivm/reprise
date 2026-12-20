//! QQ 音乐 / 酷狗系加密容器解密（QMC 系列 / KGM v5 / KGG）。
//!
//! 移植自 Aaron-gx/KGG-Decryptor 的 `tauri-app/src-tauri/src/{lib.rs,formats.rs}`
//! （MIT License，Copyright (c) Aaron-gx 及 KGG-Decryptor 贡献者）。
//! 纯计算、无网络、无 IO；密钥经 [`KeyStore`] 由调用方（`reprise decrypt` 命令）提供。
//!
//! # 支持范围
//! - **QMC 系列**（QQ 音乐）：`.qmc0/.qmc2/.qmc3/.qmc4/.qmc6/.qmc8/.qmcflac/.qmcogg/.tkm`
//!   与 QMC2 容器别名 `.mflac/.mflac0/.mflac1/.mgg/.mgg0/.mgg1/.mggl`。
//!   QTag / 旧式 ekey 尾部自带密钥，可离线解密；
//!   `musicex` / `STag` 尾部需要 QQ 音乐会话取钥，干净报错（暂不支持离线解密）。
//! - **KGM v5**（酷狗桌面版）与 **KGG**（酷狗新版）：按 audio_hash 查外部 ekey
//!   （[`KeyStore`]），经 [`derive_key`] + [`QmcCipher`] 解密。
//!
//! 酷狗桌面版密钥库 `KGMusicV3.db`（SQLite）不做自动提取：reprise 保持「纯 Rust + 轻」，
//! 不引 SQLite 依赖；用户经 `--ekey/--ekey-file/--keys-json/--mmkv` 提供密钥
//! （桌面版用户可先用其他工具导出 hash→ekey 映射）。

use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine as _};

use crate::chinese::{read_u32_le, sniff_audio, KGM_MAGIC};
use crate::{bail, Error, Result};

const TEA_DELTA: u32 = 0x9E37_79B9;

// ---------------------------------------------------------------------------
// 腾讯 TEA（QQ 音乐 ekey 密钥派生专用）
// ---------------------------------------------------------------------------

/// TEA 单块解密（16 轮，大端 u32×2，delta = 0x9E3779B9）。
fn tea_decrypt_block(block: &[u8], key: &[u8]) -> [u8; 8] {
    let mut v0 = u32::from_be_bytes(block[0..4].try_into().unwrap());
    let mut v1 = u32::from_be_bytes(block[4..8].try_into().unwrap());
    let k: [u32; 4] = [
        u32::from_be_bytes(key[0..4].try_into().unwrap()),
        u32::from_be_bytes(key[4..8].try_into().unwrap()),
        u32::from_be_bytes(key[8..12].try_into().unwrap()),
        u32::from_be_bytes(key[12..16].try_into().unwrap()),
    ];
    let mut s = TEA_DELTA.wrapping_mul(16);
    for _ in 0..16 {
        let t = (v0 << 4).wrapping_add(k[2]) ^ v0.wrapping_add(s) ^ (v0 >> 5).wrapping_add(k[3]);
        v1 = v1.wrapping_sub(t);
        let t = (v1 << 4).wrapping_add(k[0]) ^ v1.wrapping_add(s) ^ (v1 >> 5).wrapping_add(k[1]);
        v0 = v0.wrapping_sub(t);
        s = s.wrapping_sub(TEA_DELTA);
    }
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&v0.to_be_bytes());
    out[4..8].copy_from_slice(&v1.to_be_bytes());
    out
}

/// 腾讯 TEA 流式解密：首块解出头部（pad 长度 + salt + 零填充），其余块按
/// 「异或前块 → TEA 解密」的变体链展开。输入必须为 8 的倍数且 ≥ 16 字节。
fn decrypt_tencent_tea(input: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    const SALT_LEN: usize = 2;
    const ZERO_LEN: usize = 7;
    if input.len() % 8 != 0 || input.len() < 16 {
        bail!("invalid TEA input");
    }
    let mut dest = tea_decrypt_block(&input[..8], key).to_vec();
    let pad_len = (dest[0] & 0x7) as usize;
    let out_len = input
        .len()
        .checked_sub(1 + pad_len + SALT_LEN + ZERO_LEN)
        .ok_or_else(|| Error::new("invalid TEA padding"))?;
    let mut out = vec![0u8; out_len];
    let mut iv_prev = vec![0u8; 8];
    let mut iv_cur = input[..8].to_vec();
    let mut in_pos = 8usize;
    let mut dest_idx = 1 + pad_len;
    let crypt_block = |dest: &mut Vec<u8>,
                       iv_prev: &mut Vec<u8>,
                       iv_cur: &mut Vec<u8>,
                       in_pos: &mut usize,
                       dest_idx: &mut usize| {
        std::mem::swap(iv_prev, iv_cur);
        *iv_cur = input[*in_pos..*in_pos + 8].to_vec();
        for i in 0..8 {
            dest[i] ^= iv_cur[i];
        }
        *dest = tea_decrypt_block(dest, key).to_vec();
        *in_pos += 8;
        *dest_idx = 0;
    };
    let mut i = 1usize;
    while i <= SALT_LEN {
        if dest_idx < 8 {
            dest_idx += 1;
            i += 1;
        } else {
            crypt_block(&mut dest, &mut iv_prev, &mut iv_cur, &mut in_pos, &mut dest_idx);
        }
    }
    let mut out_pos = 0usize;
    while out_pos < out_len {
        if dest_idx < 8 {
            out[out_pos] = dest[dest_idx] ^ iv_prev[dest_idx];
            dest_idx += 1;
            out_pos += 1;
        } else {
            crypt_block(&mut dest, &mut iv_prev, &mut iv_cur, &mut in_pos, &mut dest_idx);
        }
    }
    Ok(out)
}

/// QQ 音乐密钥派生的固定 salt 表（`tan(salt + 0.1i)` 截断 u8）。
fn simple_make_key(salt: u8, length: usize) -> Vec<u8> {
    (0..length)
        .map(|i| {
            let tmp = ((salt as f64) + (i as f64) * 0.1).tan().abs() * 100.0;
            tmp as u8
        })
        .collect()
}

/// v1 派生：`raw[0..8]` 与 salt 表交织成 TEA key，TEA 解密 `raw[8..]`，前插 `raw[0..8]`。
fn derive_key_v1(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() < 16 {
        bail!("key too short");
    }
    let sk = simple_make_key(106, 8);
    let mut tea_key = vec![0u8; 16];
    for i in 0..8 {
        tea_key[i * 2] = sk[i];
        tea_key[i * 2 + 1] = raw[i];
    }
    let decrypted = decrypt_tencent_tea(&raw[8..], &tea_key)?;
    let mut result = raw[..8].to_vec();
    result.extend(decrypted);
    Ok(result)
}

/// v2 派生（EncV2）：双重 TEA 解密后再 base64 解码。
fn derive_key_v2(raw: &[u8]) -> Result<Vec<u8>> {
    let k1: [u8; 16] = [
        0x33, 0x38, 0x36, 0x5A, 0x4A, 0x59, 0x21, 0x40, 0x23, 0x2A, 0x24, 0x25, 0x5E, 0x26, 0x29,
        0x28,
    ];
    let k2: [u8; 16] = [
        0x2A, 0x2A, 0x23, 0x21, 0x28, 0x23, 0x24, 0x25, 0x26, 0x5E, 0x61, 0x31, 0x63, 0x5A, 0x2C,
        0x54,
    ];
    let buf = decrypt_tencent_tea(raw, &k1)?;
    let buf = decrypt_tencent_tea(&buf, &k2)?;
    let decoded = STANDARD
        .decode(&buf)
        .map_err(|e| Error::new(format!("base64 error: {e}")))?;
    Ok(decoded)
}

/// ekey → 解密密钥：base64 解码 →（`QQMusic EncV2,Key:` 前缀则走 v2）→ v1 派生。
pub fn derive_key(ekey: &str) -> Result<Vec<u8>> {
    let raw = STANDARD
        .decode(ekey)
        .map_err(|e| Error::new(format!("base64 error: {e}")))?;
    let v2_prefix = b"QQMusic EncV2,Key:";
    let raw = if raw.starts_with(v2_prefix) {
        derive_key_v2(&raw[v2_prefix.len()..])?
    } else {
        raw
    };
    derive_key_v1(&raw)
}

// ---------------------------------------------------------------------------
// QmcCipher：三种密钥流（Map / Rc4 / Static），解密即加密（对称）
// ---------------------------------------------------------------------------

/// Map 流：`key[(offset² + 71214) % len]` 循环左移 `((idx & 7) + 4) % 8` 位后异或。
#[derive(Debug)]
pub struct MapCipher {
    key: Vec<u8>,
    size: usize,
}

impl MapCipher {
    fn new(key: Vec<u8>) -> Self {
        let size = key.len();
        Self { key, size }
    }
    fn mask(&self, offset: usize) -> u8 {
        let offset = if offset > 0x7FFF { offset % 0x7FFF } else { offset };
        let idx = (offset * offset + 71214) % self.size;
        let v = self.key[idx];
        let r = ((idx as u8 & 0x7) + 4) % 8;
        ((v << r) | (v >> r)) & 0xFF
    }
    fn decrypt(&self, buf: &mut [u8], offset: usize) {
        for i in 0..buf.len() {
            buf[i] ^= self.mask(offset + i);
        }
    }
}

/// 分段 RC4 流：前 128 字节走 `seg_skip` 密钥流，之后按 5120 字节分段，
/// 每段以独立 RC4 盒展开（盒状态每段重置）。
#[derive(Debug)]
pub struct Rc4Cipher {
    key: Vec<u8>,
    n: usize,
    box_state: Vec<u8>,
    hash: u32,
}

impl Rc4Cipher {
    const SEG: usize = 5120;
    const FIRST: usize = 128;

    fn new(key: Vec<u8>) -> Self {
        let n = key.len();
        let mut bx: Vec<u8> = (0..n).map(|i| (i & 0xFF) as u8).collect();
        let mut j = 0usize;
        for i in 0..n {
            j = (j + bx[i] as usize + key[i % n] as usize) % n;
            bx.swap(i, j);
        }
        let mut c = Self {
            key,
            n,
            box_state: bx,
            hash: 1,
        };
        c.compute_hash_base();
        c
    }

    fn compute_hash_base(&mut self) {
        self.hash = 1;
        for i in 0..self.n {
            let v = self.key[i] as u32;
            if v == 0 {
                continue;
            }
            let next = self.hash.wrapping_mul(v);
            if next == 0 || next <= self.hash {
                break;
            }
            self.hash = next;
        }
    }

    fn seg_skip(&self, id: usize) -> usize {
        let seed = self.key[id % self.n] as usize;
        let denom = (id + 1) * seed;
        if denom == 0 {
            return 0;
        }
        let val = (self.hash as f64) / (denom as f64) * 100.0;
        if val.is_nan() || val.is_infinite() {
            return 0;
        }
        (val as usize) % self.n
    }

    fn decrypt(&self, buf: &mut [u8], offset: usize) {
        let mut off = offset;
        let mut processed = 0usize;
        let mut to_go = buf.len();
        if off < Self::FIRST {
            let sz = to_go.min(Self::FIRST - off);
            self.enc_first(&mut buf[processed..processed + sz], off);
            off += sz;
            to_go -= sz;
            processed += sz;
        }
        if to_go > 0 && off % Self::SEG != 0 {
            let sz = to_go.min(Self::SEG - off % Self::SEG);
            self.enc_seg(&mut buf[processed..processed + sz], off);
            off += sz;
            to_go -= sz;
            processed += sz;
        }
        while to_go > Self::SEG {
            self.enc_seg(&mut buf[processed..processed + Self::SEG], off);
            off += Self::SEG;
            to_go -= Self::SEG;
            processed += Self::SEG;
        }
        if to_go > 0 {
            self.enc_seg(&mut buf[processed..], off);
        }
    }

    fn enc_first(&self, buf: &mut [u8], offset: usize) {
        for i in 0..buf.len() {
            buf[i] ^= self.key[self.seg_skip(offset + i)];
        }
    }

    fn enc_seg(&self, buf: &mut [u8], offset: usize) {
        let mut bx = self.box_state.clone();
        let mut j = 0usize;
        let mut k = 0usize;
        let skip = (offset % Self::SEG) + self.seg_skip(offset / Self::SEG);
        for i in -(skip as isize)..(buf.len() as isize) {
            j = (j + 1) % self.n;
            k = (bx[j] as usize + k) % self.n;
            bx.swap(j, k);
            if i >= 0 {
                buf[i as usize] ^= bx[(bx[j] as usize + bx[k] as usize) % self.n];
            }
        }
    }
}

/// 静态流：固定 256 字节盒，`BOX[(period² + 27) & 0xff]` 异或（period 超 0x7FFF 取模）。
#[derive(Debug)]
pub struct StaticCipher;

impl StaticCipher {
    fn decrypt(&self, buf: &mut [u8], offset: usize) {
const BOX: [u8; 256] = [
            0x77,0x48,0x32,0x73,0xDE,0xF2,0xC0,0xC8,0x95,0xEC,0x30,0xB2,0x51,0xC3,0xE1,0xA0,
            0x9E,0xE6,0x9D,0xCF,0xFA,0x7F,0x14,0xD1,0xCE,0xB8,0xDC,0xC3,0x4A,0x67,0x93,0xD6,
            0x28,0xC2,0x91,0x70,0xCA,0x8D,0xA2,0xA4,0xF0,0x08,0x61,0x90,0x7E,0x6F,0xA2,0xE0,
            0xEB,0xAE,0x3E,0xB6,0x67,0xC7,0x92,0xF4,0x91,0xB5,0xF6,0x6C,0x5E,0x84,0x40,0xF7,
            0xF3,0x1B,0x02,0x7F,0xD5,0xAB,0x41,0x89,0x28,0xF4,0x25,0xCC,0x52,0x11,0xAD,0x43,
            0x68,0xA6,0x41,0x8B,0x84,0xB5,0xFF,0x2C,0x92,0x4A,0x26,0xD8,0x47,0x6A,0x7C,0x95,
            0x61,0xCC,0xE6,0xCB,0xBB,0x3F,0x47,0x58,0x89,0x75,0xC3,0x75,0xA1,0xD9,0xAF,0xCC,
            0x08,0x73,0x17,0xDC,0xAA,0x9A,0xA2,0x16,0x41,0xD8,0xA2,0x06,0xC6,0x8B,0xFC,0x66,
            0x34,0x9F,0xCF,0x18,0x23,0xA0,0x0A,0x74,0xE7,0x2B,0x27,0x70,0x92,0xE9,0xAF,0x37,
            0xE6,0x8C,0xA7,0xBC,0x62,0x65,0x9C,0xC2,0x08,0xC9,0x88,0xB3,0xF3,0x43,0xAC,0x74,
            0x2C,0x0F,0xD4,0xAF,0xA1,0xC3,0x01,0x64,0x95,0x4E,0x48,0x9F,0xF4,0x35,0x78,0x95,
            0x7A,0x39,0xD6,0x6A,0xA0,0x6D,0x40,0xE8,0x4F,0xA8,0xEF,0x11,0x1D,0xF3,0x1B,0x3F,
            0x3F,0x07,0xDD,0x6F,0x5B,0x19,0x30,0x19,0xFB,0xEF,0x0E,0x37,0xF0,0x0E,0xCD,0x16,
            0x49,0xFE,0x53,0x47,0x13,0x1A,0xBD,0xA4,0xF1,0x40,0x19,0x60,0x0E,0xED,0x68,0x09,
            0x06,0x5F,0x4D,0xCF,0x3D,0x1A,0xFE,0x20,0x77,0xE4,0xD9,0xDA,0xF9,0xA4,0x2B,0x76,
            0x1C,0x71,0xDB,0x00,0xBC,0xFD,0x0C,0x6C,0xA5,0x47,0xF7,0xF6,0x00,0x79,0x4A,0x11
        ];
        for (i, byte) in buf.iter_mut().enumerate() {
            let at = offset + i;
            let period = if at > 0x7fff { at % 0x7fff } else { at };
            *byte ^= BOX[(period * period + 27) & 0xff];
        }
    }
}

/// QMC 解密器：密钥 > 300 字节走 Rc4，否则非空走 Map；空密钥无法建解密器。
#[derive(Debug)]
pub enum QmcCipher {
    Map(MapCipher),
    Rc4(Rc4Cipher),
    Static(StaticCipher),
}

impl QmcCipher {
    /// 由 [`derive_key`] 的输出建解密器；空密钥返回 `None`。
    pub fn new(key: Vec<u8>) -> Option<Self> {
        if key.len() > 300 {
            Some(Self::Rc4(Rc4Cipher::new(key)))
        } else if !key.is_empty() {
            Some(Self::Map(MapCipher::new(key)))
        } else {
            None
        }
    }

    /// 无密钥静态流（QMC 尾部无 ekey 时的回退）。
    pub fn static_cipher() -> Self {
        Self::Static(StaticCipher)
    }

    /// 就地解密 `buf`；`offset` 为 buf 首字节在原始文件中的偏移（密钥流相位）。
    pub fn decrypt(&self, buf: &mut [u8], offset: usize) {
        match self {
            Self::Map(m) => m.decrypt(buf, offset),
            Self::Rc4(r) => r.decrypt(buf, offset),
            Self::Static(s) => s.decrypt(buf, offset),
        }
    }
}

// ---------------------------------------------------------------------------
// QMC 容器（QQ 音乐）
// ---------------------------------------------------------------------------

/// 解密 QMC 系列容器文件，返回 `(音频字节, 嗅探扩展名)`。
///
/// 尾部分派（与参考实现一致）：
/// - `musicex\0` 尾部：需要 QQ 音乐会话取钥，干净报错；
/// - `STag` 尾部：不含可离线使用的密钥，干净报错；
/// - `QTag` 尾部：ekey 文本以 `,` 结尾 + u32 BE 密钥长度；
/// - 旧式尾部：`[ekey 文本][u32 LE 长度]`（长度 ≤ 0xFFFF，裁尾部 NUL）；
/// - 其余：静态流全文件解密。
pub fn decrypt_qmc(data: &[u8]) -> Result<(Vec<u8>, String)> {
    if data.len() < 4 {
        bail!("QMC file too short");
    }
    if data.len() >= 16 && data.ends_with(b"musicex\0") {
        let trailer = &data[data.len() - 16..];
        let footer_len = u32::from_le_bytes(trailer[..4].try_into().unwrap()) as usize;
        let version = u32::from_le_bytes(trailer[4..8].try_into().unwrap());
        if footer_len != 0xc0 || version != 1 || footer_len >= data.len() {
            bail!("invalid musicex trailer version or length");
        }
        bail!("musicex files require a QQ Music session for keys; offline decryption is not supported");
    }
    let last4 = &data[data.len() - 4..];
    let (audio_len, cipher) = if last4 == b"STag" {
        bail!("STag files contain no offline-usable key");
    } else if last4 == b"QTag" {
        if data.len() < 8 {
            bail!("QTag file too short");
        }
        let key_len =
            u32::from_be_bytes(data[data.len() - 8..data.len() - 4].try_into().unwrap()) as usize;
        let audio_len = data
            .len()
            .checked_sub(8 + key_len)
            .ok_or_else(|| Error::new("invalid QTag key length"))?;
        let raw = &data[audio_len..data.len() - 8];
        let key_end = raw
            .iter()
            .position(|b| *b == b',')
            .ok_or_else(|| Error::new("incomplete QTag ekey"))?;
        let cipher = QmcCipher::new(
            derive_key(
                std::str::from_utf8(&raw[..key_end])
                    .map_err(|_| Error::new("QTag ekey is not text"))?,
            )?,
        )
        .ok_or_else(|| Error::new("invalid QTag ekey"))?;
        (audio_len, cipher)
    } else {
        // 旧式 ekey 尾部：[ekey 文本][u32 LE 长度]。unlock-music 接受最大
        // 0xFFFF 的长度并裁掉尾部 NUL 填充；部分 QQ 音乐版本会把 ekey 字段填充到固定长度。
        let key_len = u32::from_le_bytes(last4.try_into().unwrap()) as usize;
        if key_len > 0 && key_len <= 0xFFFF {
            let audio_len = data
                .len()
                .checked_sub(4 + key_len)
                .ok_or_else(|| Error::new("invalid QMC key length"))?;
            let raw = &data[audio_len..data.len() - 4];
            let raw_text = std::str::from_utf8(raw)
                .map_err(|_| Error::new("QMC ekey is not text"))?
                .trim_end_matches('\0');
            let cipher = QmcCipher::new(derive_key(raw_text)?)
                .ok_or_else(|| Error::new("invalid QMC ekey"))?;
            (audio_len, cipher)
        } else {
            (data.len(), QmcCipher::static_cipher())
        }
    };
    let mut audio = data[..audio_len].to_vec();
    cipher.decrypt(&mut audio, 0);
    let format = sniff_audio(&audio)?;
    Ok((audio, format))
}

// ---------------------------------------------------------------------------
// KGG / KGM v5 容器（酷狗）
// ---------------------------------------------------------------------------

/// KGG / KGM v5 文件头（magic + 音频偏移 + crypto 版本 + audio_hash）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KggHeader {
    pub audio_offset: usize,
    pub audio_hash: String,
}

/// 解析 KGG/KGM v5 头：magic 必须为 KGM_MAGIC，crypto 版本必须为 5；
/// audio_hash 位于 0x44（长度 u32 LE）+ 0x48（字符串，裁尾部 NUL）。
pub fn parse_kgg_header(data: &[u8]) -> Result<KggHeader> {
    if data.len() < 0x4C || !data.starts_with(&KGM_MAGIC) {
        bail!("invalid KGG file");
    }
    let audio_offset = read_u32_le(data, 0x10)? as usize;
    let crypto_ver = read_u32_le(data, 0x14)?;
    if crypto_ver != 5 {
        bail!("unsupported KGG cipher version {crypto_ver}");
    }
    let pos = 0x44; // 0x3C + 8
    let hash_len = read_u32_le(data, pos)? as usize;
    if hash_len == 0 || pos + 4 + hash_len > data.len() {
        bail!("invalid KGG audio hash");
    }
    let audio_hash = String::from_utf8_lossy(&data[pos + 4..pos + 4 + hash_len])
        .trim_end_matches('\0')
        .to_string();
    Ok(KggHeader {
        audio_offset,
        audio_hash,
    })
}

/// 解密 KGG 容器：audio_hash → [`KeyStore`] 查 ekey → [`derive_key`] → [`QmcCipher`]。
pub fn decrypt_kgg(data: &[u8], keys: &KeyStore) -> Result<(Vec<u8>, String)> {
    let header = parse_kgg_header(data)?;
    if header.audio_offset > data.len() {
        bail!("KGG audio offset out of file range");
    }
    let ekey = keys.lookup(&header.audio_hash).ok_or_else(|| {
        Error::new(format!(
            "KGG requires ekey: no key for audio_hash={} (provide via --ekey/--ekey-file/--keys-json/--mmkv)",
            header.audio_hash
        ))
    })?;
    let cipher = QmcCipher::new(derive_key(ekey)?)
        .ok_or_else(|| Error::new("KGG: cannot build decryptor from ekey"))?;
    let mut audio = data[header.audio_offset..].to_vec();
    cipher.decrypt(&mut audio, 0);
    let format = sniff_audio(&audio)?;
    Ok((audio, format))
}

// ---------------------------------------------------------------------------
// 外部密钥库
// ---------------------------------------------------------------------------

/// 外部密钥库：KGM v5 / KGG 按 audio_hash 查 ekey；QMC 的 QTag/旧式尾部自带密钥、不走本库。
///
/// 查表优先级：[`KeyStore::by_audio_id`] 精确匹配 → [`KeyStore::ekey`] 回退。
#[derive(Debug, Clone, Default)]
pub struct KeyStore {
    /// 回退 ekey（`--ekey` / `--ekey-file` 提供，适用于任意 audio_hash）。
    pub ekey: Option<String>,
    /// audio_hash → ekey 映射（`--keys-json` / `--mmkv` 提供）。
    pub by_audio_id: BTreeMap<String, String>,
}

impl KeyStore {
    /// 按 audio_hash 查 ekey：先查映射表，再回退显式 ekey。
    pub fn lookup(&self, audio_hash: &str) -> Option<&str> {
        self.by_audio_id
            .get(audio_hash)
            .map(String::as_str)
            .or(self.ekey.as_deref())
    }
}

/// 解析酷狗概念版安卓端的 MMKV 密钥文件 `mggkey_multi_process`。
///
/// 内容为 mggHash(EncryptionKeyId) → ekey(EncryptionKey) 键值对；
/// MMKV 存储格式：每项为 `[32 位 hex hash][varint 项长度][varint 字符串长度][字符串]`。
pub fn parse_mmkv_ekey_map(data: &[u8]) -> BTreeMap<String, String> {
    fn read_varint(d: &[u8], at: usize) -> Option<(u64, usize)> {
        let mut val: u64 = 0;
        let mut shift = 0;
        let mut i = at;
        loop {
            let b = *d.get(i)?;
            val |= ((b & 0x7f) as u64) << shift;
            i += 1;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 63 {
                return None;
            }
        }
        Some((val, i))
    }
    let mut map = BTreeMap::new();
    let mut i = 0usize;
    while i + 32 <= data.len() {
        let chunk = &data[i..i + 32];
        if chunk.iter().all(|b| b.is_ascii_hexdigit()) {
            if let Ok(h) = std::str::from_utf8(chunk) {
                let h = h.to_ascii_lowercase();
                // 跳过第一个 varint（整项长度），再读第二个 varint 作为字符串长度。
                if let Some((_, p)) = read_varint(data, i + 32) {
                    if let Some((len, p2)) = read_varint(data, p) {
                        let len = len as usize;
                        if p2 + len <= data.len() {
                            let s = &data[p2..p2 + len];
                            if s.iter().all(|b| b.is_ascii() || *b == 0) {
                                let val =
                                    String::from_utf8_lossy(s).trim_end_matches('\0').to_string();
                                if !val.is_empty() && val.len() > 16 {
                                    map.insert(h.clone(), val);
                                    i = p2 + len;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    map
}

// ---------------------------------------------------------------------------
// 合成测试向量（pub：供 `reprise decrypt` 的 CLI 端到端测试复用）
// ---------------------------------------------------------------------------

/// 构造一个结构合法的 ekey（base64 of 32 字节，`derive_key` v1 路径可用）。
fn synthetic_ekey(tag: u8) -> String {
    let raw: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(7).wrapping_add(tag)).collect();
    STANDARD.encode(raw)
}

/// 合成 QMC 文件（旧式 ekey 尾部 + Map 流）：`decrypt_qmc` 可解出 FLAC 明文。
pub fn synthetic_qmc_for_test() -> Vec<u8> {
    let ekey = synthetic_ekey(3);
    let plain: Vec<u8> = b"fLaC\x00\x00\x00\x22"
        .iter()
        .copied()
        .chain((0..512u32).map(|i| (i % 251) as u8))
        .collect();
    let cipher = QmcCipher::new(derive_key(&ekey).unwrap()).unwrap();
    let mut enc = plain;
    cipher.decrypt(&mut enc, 0);
    let mut out = enc;
    out.extend_from_slice(ekey.as_bytes());
    out.extend_from_slice(&(ekey.len() as u32).to_le_bytes());
    out
}

/// 合成 KGG / KGM v5 文件：返回 `(文件字节, audio_hash, ekey)`。
///
/// 头部 0x68 字节（magic + 偏移 + crypto_ver=5 + audio_hash），音频区经
/// [`QmcCipher`]（Map 流，ekey 派生）加密；明文以 `fLaC` 开头。
pub fn synthetic_kgg_for_test() -> (Vec<u8>, String, String) {
    let audio_hash = "0123456789abcdef0123456789abcdef";
    let ekey = synthetic_ekey(11);
    let plain: Vec<u8> = b"fLaC\x00\x00\x00\x22"
        .iter()
        .copied()
        .chain((0..512u32).map(|i| (i % 253) as u8))
        .collect();
    let cipher = QmcCipher::new(derive_key(&ekey).unwrap()).unwrap();
    let mut enc = plain;
    cipher.decrypt(&mut enc, 0);

    let header_size = 0x68usize;
    let mut header = vec![0u8; header_size];
    header[..16].copy_from_slice(&KGM_MAGIC);
    header[0x10..0x14].copy_from_slice(&(header_size as u32).to_le_bytes());
    header[0x14..0x18].copy_from_slice(&5u32.to_le_bytes());
    header[0x44..0x48].copy_from_slice(&(audio_hash.len() as u32).to_le_bytes());
    header[0x48..0x48 + audio_hash.len()].copy_from_slice(audio_hash.as_bytes());

    let mut file = header;
    file.extend(enc);
    (file, audio_hash.to_owned(), ekey)
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // ---- derive_key / TEA：结构合法性与错误路径 ----
    //
    // 说明：TEA 的加密方向不在移植范围内（参考实现只有解密），无法离线合成
    // 「真实 ekey」已知答案；此处验证结构路径与错误干净性，密码正确性由
    // QMC/KGG 容器级往返测试覆盖（同一 derive_key 路径），真实 ekey 文件属
    // 用户侧验证。逐字节一致的移植以参考实现为对照基准。

    #[test]
    fn derive_key_rejects_bad_base64() {
        assert!(derive_key("not base64 !!").is_err());
    }

    #[test]
    fn derive_key_rejects_short_payload() {
        let short = STANDARD.encode([7u8; 8]); // < 16 字节 → v1 拒绝
        assert!(derive_key(&short).is_err());
    }

    #[test]
    fn derive_key_accepts_structurally_valid_ekey() {
        let key = derive_key(&synthetic_ekey(1)).unwrap();
        assert!(!key.is_empty());
        // v1 输出 = raw[0..8] 前插 + TEA 解密段（长度 ≥ 8）。
        assert!(key.len() >= 8);
    }

    #[test]
    fn derive_key_encv2_prefix_garbage_is_rejected() {
        let mut payload = b"QQMusic EncV2,Key:".to_vec();
        payload.extend(STANDARD.decode(&synthetic_ekey(5)).unwrap()); // 短且非 TEA 合法
        let ekey = STANDARD.encode(&payload);
        assert!(derive_key(&ekey).is_err());
    }

    // ---- QmcCipher：对称往返 ----

    #[test]
    fn static_cipher_is_reversible() {
        let plain = b"ID3 synthetic qmc payload".to_vec();
        let mut buf = plain.clone();
        let cipher = QmcCipher::static_cipher();
        cipher.decrypt(&mut buf, 0);
        cipher.decrypt(&mut buf, 0);
        assert_eq!(buf, plain);
    }

    #[test]
    fn map_cipher_is_reversible_at_offsets() {
        let key: Vec<u8> = (0..16u8).map(|i| i.wrapping_mul(31).wrapping_add(7)).collect();
        let cipher = QmcCipher::new(key.clone()).unwrap();
        let plain: Vec<u8> = (0..1000u32).map(|i| (i % 256) as u8).collect();
        for offset in [0usize, 1, 12345, 0x8000] {
            let mut buf = plain.clone();
            cipher.decrypt(&mut buf, offset);
            assert_ne!(buf, plain, "offset {offset}: cipher must change bytes");
            cipher.decrypt(&mut buf, offset);
            assert_eq!(buf, plain, "offset {offset}: round-trip failed");
        }
    }

    #[test]
    fn rc4_cipher_is_reversible_across_segments() {
        // key > 300 → Rc4 流；明文跨 FIRST(128) 与多个 SEG(5120) 段。
        let key: Vec<u8> = (0..400u32).map(|i| (i.wrapping_mul(37) % 251) as u8).collect();
        let cipher = QmcCipher::new(key).unwrap();
        let plain: Vec<u8> = (0..13000u32).map(|i| (i % 256) as u8).collect();
        let mut buf = plain.clone();
        cipher.decrypt(&mut buf, 0);
        assert_ne!(buf, plain);
        cipher.decrypt(&mut buf, 0);
        assert_eq!(buf, plain);
    }

    #[test]
    fn empty_key_has_no_cipher() {
        assert!(QmcCipher::new(vec![]).is_none());
    }

    // ---- QMC 容器 ----

    #[test]
    fn qmc_legacy_ekey_trailer_round_trip() {
        let file = synthetic_qmc_for_test();
        let (audio, ext) = decrypt_qmc(&file).unwrap();
        assert_eq!(&audio[..4], b"fLaC");
        assert_eq!(ext, "flac");
    }

    #[test]
    fn qmc_qtag_trailer_round_trip() {
        let ekey = synthetic_ekey(23);
        let plain: Vec<u8> = b"ID3\x00 synthetic qtag payload"
            .iter()
            .copied()
            .chain((0..300u32).map(|i| (i % 255) as u8))
            .collect();
        let cipher = QmcCipher::new(derive_key(&ekey).unwrap()).unwrap();
        let mut enc = plain.clone();
        cipher.decrypt(&mut enc, 0);

        // 布局：[audio][ekey 文本][','][填充][u32 BE key_len]["QTag"]
        let key_len = ekey.len() + 1 + 8; // ekey + 逗号 + 8 字节填充
        let mut raw = ekey.as_bytes().to_vec();
        raw.push(b',');
        raw.extend(std::iter::repeat(0u8).take(8));
        assert_eq!(raw.len(), key_len);

        let mut file = enc;
        file.extend(raw);
        file.extend_from_slice(&(key_len as u32).to_be_bytes());
        file.extend_from_slice(b"QTag");

        let (audio, ext) = decrypt_qmc(&file).unwrap();
        assert_eq!(audio, plain);
        assert_eq!(ext, "mp3");
    }

    #[test]
    fn qmc_static_fallback_when_trailer_not_ekey() {
        // 尾部 4 字节为 0（key_len = 0）→ 静态流全文件解密。
        let plain: Vec<u8> = b"OggS\x00 synthetic qmc static".to_vec();
        let cipher = QmcCipher::static_cipher();
        let mut enc = plain.clone();
        cipher.decrypt(&mut enc, 0);
        let mut file = enc;
        file.extend_from_slice(&0u32.to_le_bytes());
        // 静态流对整文件作用：明文部分复原，4 字节尾部被静态加密后残留在输出末尾
        // （与参考实现一致：该回退路径不剥尾部）。
        let (audio, ext) = decrypt_qmc(&file).unwrap();
        assert_eq!(&audio[..plain.len()], &plain[..]);
        assert_ne!(&audio[plain.len()..], &[0u8; 4][..], "trailer must stay encrypted");
        assert_eq!(ext, "ogg");
    }

    #[test]
    fn qmc_musicex_footer_is_rejected() {
        let mut data = vec![0u8; 32];
        data.extend(vec![0u8; 0xc0]);
        let at = data.len() - 16;
        data[at..at + 4].copy_from_slice(&(0xc0u32).to_le_bytes());
        data[at + 4..at + 8].copy_from_slice(&1u32.to_le_bytes());
        data[at + 8..].copy_from_slice(b"musicex\0");
        let err = decrypt_qmc(&data).unwrap_err().to_string();
        assert!(err.contains("musicex"), "got: {err}");
    }

    #[test]
    fn qmc_stag_is_rejected() {
        let mut data = b"ID3 something".to_vec();
        data.extend_from_slice(b"STag");
        let err = decrypt_qmc(&data).unwrap_err().to_string();
        assert!(err.contains("STag"), "got: {err}");
    }

    #[test]
    fn qmc_truncated_and_short_files_error_cleanly() {
        assert!(decrypt_qmc(&[1, 2]).is_err()); // < 4 字节
        let file = synthetic_qmc_for_test();
        assert!(decrypt_qmc(&file[..file.len() / 2]).is_err()); // 截断
    }

    // ---- KGG / KGM v5 ----

    #[test]
    fn kgg_round_trip_with_key_store() {
        let (file, hash, ekey) = synthetic_kgg_for_test();
        let mut keys = KeyStore::default();
        keys.by_audio_id.insert(hash, ekey);
        let (audio, ext) = decrypt_kgg(&file, &keys).unwrap();
        assert_eq!(&audio[..4], b"fLaC");
        assert_eq!(ext, "flac");
    }

    #[test]
    fn kgg_falls_back_to_explicit_ekey() {
        let (file, _hash, ekey) = synthetic_kgg_for_test();
        let keys = KeyStore {
            ekey: Some(ekey),
            by_audio_id: Default::default(),
        };
        let (audio, _) = decrypt_kgg(&file, &keys).unwrap();
        assert_eq!(&audio[..4], b"fLaC");
    }

    #[test]
    fn kgg_without_key_errors_with_hint() {
        let (file, _hash, _ekey) = synthetic_kgg_for_test();
        let err = decrypt_kgg(&file, &KeyStore::default())
            .unwrap_err()
            .to_string();
        assert!(err.contains("--ekey"), "got: {err}");
        assert!(err.contains("audio_hash="), "got: {err}");
    }

    #[test]
    fn kgg_wrong_version_and_magic_are_rejected() {
        let (mut file, _hash, _ekey) = synthetic_kgg_for_test();
        file[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
        assert!(decrypt_kgg(&file, &KeyStore::default()).is_err());

        let (mut file2, _, _) = synthetic_kgg_for_test();
        file2[0] ^= 0xFF; // 破坏 magic
        assert!(decrypt_kgg(&file2, &KeyStore::default()).is_err());
    }

    #[test]
    fn kgg_truncated_header_is_rejected() {
        let (file, _, _) = synthetic_kgg_for_test();
        assert!(decrypt_kgg(&file[..0x40], &KeyStore::default()).is_err());
        assert!(decrypt_kgg(&file, &KeyStore::default()).is_err()); // 无密钥（hash 区完整但查不到）
    }

    // ---- MMKV 密钥库 ----

    fn synthetic_mmkv(hash: &str, ekey: &str) -> Vec<u8> {
        let mut out = hash.as_bytes().to_vec();
        out.push(0x00); // 第一项 varint（整项长度，解析时跳过）
        out.push(ekey.len() as u8); // 第二项 varint（字符串长度）
        out.extend_from_slice(ekey.as_bytes());
        out
    }

    #[test]
    fn mmkv_parses_ekey_pairs() {
        let hash = "0123456789abcdef0123456789abcdef";
        let ekey = synthetic_ekey(42);
        let blob = synthetic_mmkv(hash, &ekey);
        let map = parse_mmkv_ekey_map(&blob);
        assert_eq!(map.get(hash).map(String::as_str), Some(ekey.as_str()));
    }

    #[test]
    fn mmkv_ignores_garbage_and_short_values() {
        let garbage = vec![0xABu8; 64];
        assert!(parse_mmkv_ekey_map(&garbage).is_empty());
        // 值过短（≤ 16 字节）→ 不收录。
        let blob = synthetic_mmkv("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "short");
        assert!(parse_mmkv_ekey_map(&blob).is_empty());
    }

    #[test]
    fn key_store_lookup_priority() {
        let mut keys = KeyStore::default();
        keys.ekey = Some("fallback-ekey-value".into());
        keys.by_audio_id
            .insert("deadbeef".into(), "specific-ekey-value".into());
        assert_eq!(keys.lookup("deadbeef"), Some("specific-ekey-value"));
        assert_eq!(keys.lookup("other"), Some("fallback-ekey-value"));
        let empty = KeyStore::default();
        assert_eq!(empty.lookup("deadbeef"), None);
    }
}