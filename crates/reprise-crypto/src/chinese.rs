//! 中文音乐平台本地缓存解密（NCM / KWM / KGM v3 / KGE / QMC / KGM v5 / KGG）。
//!
//! 移植自 Aaron-gx/KGG-Decryptor 的 `tauri-app/src-tauri/src/formats.rs`
//! （MIT License，Copyright (c) Aaron-gx 及 KGG-Decryptor 贡献者）。
//! 复用 reprised-crypto 现有的 [`crate::md5`] / [`crate::aescrypto`] / [`crate::error`] 设施，
//! 纯计算、无网络、无 IO。
//!
//! # 支持范围
//! - **NCM**（网易云音乐）
//! - **KWM**（酷我）
//! - **KGM v3 / KGE**（酷狗 v3 / 酷狗概念版，XOR 链）
//!
//! # 外部密钥格式（KGM v5 / KGG，经 [`crate::qmc::KeyStore`] 提供 ekey）
//! - **QMC 系列**（QQ 音乐 `.qmc*` / `.mflac*` / `.mgg*` / `.tkm`）：[`crate::qmc::decrypt_qmc`]；
//!   QTag / 旧式尾部自带 ekey 可离线解密，musicex / STag 需会话取钥（干净报错）；
//! - **KGM v5**（酷狗桌面版）/ **KGG**（酷狗新版）：按 audio_hash 查外部 ekey。
//!   桌面版密钥库 `KGMusicV3.db`（SQLite）不自动提取（保持纯 Rust + 轻、不引 SQLite 依赖），
//!   经 `reprise decrypt --ekey/--ekey-file/--keys-json/--mmkv` 提供。
//!
//! 与参考实现一致：各解码器返回 `(解密音频, 嗅探出的扩展名)`；扩展名按魔数嗅探，
//! 无法识别时干净报错（不 panic）。

use crate::aescrypto::aes128_ecb_decrypt;
use crate::md5::md5;
use crate::{bail, Error, Result};

pub(crate) const KGM_MAGIC: [u8; 16] = [
    0x7c, 0xd5, 0x32, 0xeb, 0x86, 0x02, 0x7f, 0x4b, 0xa8, 0xaf, 0xa6, 0x8e, 0x0f, 0xff, 0x99, 0x14,
];
const VPR_MAGIC: [u8; 16] = [
    0x05, 0x28, 0xbc, 0x96, 0xe9, 0xe4, 0x5a, 0x43, 0x91, 0xaa, 0xbd, 0xd0, 0x7a, 0xf5, 0x36, 0x31,
];
const KWM_MAGIC_1: &[u8; 16] = b"yeelion-kuwo-tme";
const KWM_MAGIC_2: &[u8; 16] = b"yeelion-kuwo\0\0\0\0";
const KWM_PREDEFINED_KEY: &[u8; 32] = b"MoOtOiTvINGwd2E6n0E1i7L5t2IoOoNk";
const NCM_MAGIC: &[u8; 8] = b"CTENFDAM";
const NCM_CORE_KEY: [u8; 16] = [
    0x68, 0x7a, 0x48, 0x52, 0x41, 0x6d, 0x73, 0x6f, 0x35, 0x6b, 0x49, 0x6e, 0x62, 0x61, 0x78, 0x57,
];

/// 容器扩展名（用于 [`container_ext`] 剥掉 `.flac`/`.mp3` 等音频后缀后匹配真实容器）。
const CONTAINER_EXTS: &[&str] = &[
    "kgg", "kgm", "kgma", "vpr", "kge", "ncm", "kwm", "krc", "qmc0", "qmc2", "qmc3", "qmc4",
    "qmc6", "qmc8", "qmcflac", "qmcogg", "tkm", "mflac", "mflac0", "mflac1", "mgg", "mgg0", "mgg1",
    "mggl",
];

/// 解密入口：按文件名的容器扩展名分发到对应解码器。
///
/// 返回 `(解密后的音频字节, 嗅探出的扩展名)`。不支持的格式干净报错。
/// 等价于 [`decrypt_bytes_with_keys`] 配空密钥库（QMC 自带尾部密钥的格式仍可解）。
pub fn decrypt_bytes(data: &[u8], filename: &str) -> Result<(Vec<u8>, String)> {
    decrypt_bytes_with_keys(data, filename, &crate::qmc::KeyStore::default())
}

/// 带外部密钥库的解密入口：KGM v5 / KGG 按 audio_hash 查 ekey（见 [`crate::qmc::KeyStore`]）。
pub fn decrypt_bytes_with_keys(
    data: &[u8],
    filename: &str,
    keys: &crate::qmc::KeyStore,
) -> Result<(Vec<u8>, String)> {
    let ext = container_ext(filename);
    match ext.as_str() {
        "kgm" | "kgma" | "vpr" | "kge" => decrypt_kgm_with_keys(data, keys),
        "kgg" => crate::qmc::decrypt_kgg(data, keys),
        "ncm" => decrypt_ncm(data),
        "kwm" => decrypt_kwm(data),
        "krc" => bail!("KRC is a lyric format, not an audio file"),
        "qmc0" | "qmc2" | "qmc3" | "qmc4" | "qmc6" | "qmc8" | "qmcflac" | "qmcogg" | "tkm"
        | "mflac" | "mflac0" | "mflac1" | "mgg" | "mgg0" | "mgg1" | "mggl" => {
            crate::qmc::decrypt_qmc(data)
        }
        other => bail!("unsupported format .{}", if other.is_empty() { "?" } else { other }),
    }
}

/// 从文件名提取容器扩展名（小写）。
///
/// 手机客户端常追加音频后缀（如 `xxx.kgg.flac`），这里取第一个已知容器扩展名，
/// 从而剥掉 `.flac`/`.mp3` 这层。无已知容器扩展名时回退到最后一段。
fn container_ext(filename: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    for part in lower.split('.').skip(1) {
        if CONTAINER_EXTS.contains(&part) {
            return part.to_owned();
        }
    }
    lower.rsplit('.').next().unwrap_or("").to_owned()
}

/// 按魔数嗅探音频扩展名；无法识别时返回 `"bin"`。
fn sniff_ext(data: &[u8]) -> &'static str {
    if data.starts_with(b"fLaC") {
        "flac"
    } else if data.starts_with(b"ID3")
        || (data.len() >= 2 && data[0] == 0xFF && (data[1] & 0xE0) == 0xE0)
    {
        "mp3"
    } else if data.starts_with(b"OggS") {
        "ogg"
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WAVE" {
        "wav"
    } else {
        "bin"
    }
}

/// 嗅探解密结果的音频格式；`"bin"`（无法识别）视为错误。
pub(crate) fn sniff_audio(data: &[u8]) -> Result<String> {
    let ext = sniff_ext(data);
    if ext != "bin" {
        Ok(ext.to_owned())
    } else {
        bail!("unrecognized audio format after decryption")
    }
}

pub(crate) fn read_u32_le(data: &[u8], at: usize) -> Result<u32> {
    data.get(at..at + 4)
        .ok_or_else(|| Error::new("file header too short"))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// 酷狗变体 MD5：标准 MD5 后按参考实现做字节对反转。
fn kugou_md5(input: &[u8]) -> [u8; 16] {
    let digest = md5(input);
    let mut out = [0u8; 16];
    for i in (0..16).step_by(2) {
        out[i] = digest[14 - i];
        out[i + 1] = digest[15 - i];
    }
    out
}

fn decrypt_kgm_with_keys(data: &[u8], keys: &crate::qmc::KeyStore) -> Result<(Vec<u8>, String)> {
    if data.len() < 0x44 || (!data.starts_with(&KGM_MAGIC) && !data.starts_with(&VPR_MAGIC)) {
        bail!("invalid KGM file header");
    }
    let audio_offset = read_u32_le(data, 0x10)? as usize;
    let version = read_u32_le(data, 0x14)?;
    if audio_offset > data.len() {
        bail!("KGM audio offset out of file range");
    }

    let mut audio = data[audio_offset..].to_vec();
    match version {
        3 => {
            // 参考实现（unlock-music）对 v3 只定义了槽位 1。
            let slot = read_u32_le(data, 0x18)?;
            if slot != 1 {
                bail!("unsupported KGM cipher slot {slot}");
            }
            decrypt_kgm_v3(data, &mut audio);
        }
        5 => {
            // KGM v5（酷狗桌面版）：audio_hash（0x44 长度 + 0x48 字符串，裁 NUL）
            // → 外部 ekey → QmcCipher。桌面版 KGMusicV3.db 不自动提取（见模块文档）。
            let hash_len = read_u32_le(data, 0x44)? as usize;
            let hash_end = 0x48usize
                .checked_add(hash_len)
                .ok_or_else(|| Error::new("KGM audio hash overflow"))?;
            if hash_len == 0 || hash_end > data.len() {
                bail!("invalid KGM audio hash");
            }
            let hash = String::from_utf8_lossy(&data[0x48..hash_end])
                .trim_end_matches('\0')
                .to_string();
            let ekey = keys.lookup(&hash).ok_or_else(|| {
                Error::new(format!(
                    "KGM v5 requires ekey: no key for audio_hash={hash} (provide via --ekey/--ekey-file/--keys-json/--mmkv)"
                ))
            })?;
            let cipher = crate::qmc::QmcCipher::new(crate::qmc::derive_key(ekey)?)
                .ok_or_else(|| Error::new("KGM v5: cannot build decryptor from ekey"))?;
            cipher.decrypt(&mut audio, 0);
        }
        other => bail!("unsupported KGM cipher version {other}"),
    }
    let format = sniff_audio(&audio)?;
    Ok((audio, format))
}

/// KGM v3 / KGE：XOR 链就地解密（fileKey → `b ^= b<<4` → slot → 偏移折叠）。
fn decrypt_kgm_v3(header: &[u8], audio: &mut [u8]) {
    let slot = kugou_md5(&[0x6c, 0x2c, 0x2f, 0x27]);
    let file = {
        let mut v = kugou_md5(&header[0x2c..0x3c]).to_vec();
        v.push(0x6b);
        v
    };
    for (i, byte) in audio.iter_mut().enumerate() {
        *byte ^= file[i % file.len()];
        let shifted = (*byte).wrapping_shl(4);
        *byte ^= shifted;
        *byte ^= slot[i % slot.len()];
        *byte ^= (i as u32 as u8)
            ^ ((i as u32 >> 8) as u8)
            ^ ((i as u32 >> 16) as u8)
            ^ ((i as u32 >> 24) as u8);
    }
}

fn decrypt_kwm(data: &[u8]) -> Result<(Vec<u8>, String)> {
    if data.len() < 0x400
        || (!data.starts_with(KWM_MAGIC_1) && !data.starts_with(KWM_MAGIC_2))
    {
        bail!("invalid KWM file header");
    }
    let key = &data[0x18..0x20];
    let key_int = u64::from_le_bytes(key.try_into().unwrap()).to_string();
    let mut key_text = String::with_capacity(32);
    if key_int.is_empty() {
        key_text.extend(std::iter::repeat('\0').take(32));
    } else {
        for i in 0..32 {
            key_text.push(key_int.as_bytes()[i % key_int.len()] as char);
        }
    }
    let mask: Vec<u8> = KWM_PREDEFINED_KEY
        .iter()
        .zip(key_text.as_bytes())
        .map(|(a, b)| a ^ b)
        .collect();
    let mut audio = data[0x400..].to_vec();
    for (i, byte) in audio.iter_mut().enumerate() {
        *byte ^= mask[i & 0x1f];
    }
    let format = sniff_audio(&audio)?;
    Ok((audio, format))
}

fn decrypt_ncm(data: &[u8]) -> Result<(Vec<u8>, String)> {
    if data.len() < 14 || !data.starts_with(NCM_MAGIC) {
        bail!("invalid NCM file header");
    }
    let mut offset = 10usize;
    let key_len = read_u32_le(data, offset)? as usize;
    offset = offset
        .checked_add(4)
        .and_then(|v| v.checked_add(key_len))
        .ok_or_else(|| Error::new("NCM key length overflow"))?;
    if offset > data.len() || key_len == 0 {
        bail!("incomplete NCM key data");
    }
    let mut key_blob = data[offset - key_len..offset].to_vec();
    for b in &mut key_blob {
        *b ^= 0x64;
    }
    let key_plain = aes128_ecb_decrypt(&NCM_CORE_KEY, &key_blob)?;
    let key_plain = pkcs7_unpad(&key_plain)?;
    if key_plain.len() <= 17 {
        bail!("invalid NCM audio key");
    }
    let key_box = ncm_key_box(&key_plain[17..]);

    let meta_len = read_u32_le(data, offset)? as usize;
    offset = offset
        .checked_add(4)
        .and_then(|v| v.checked_add(meta_len))
        .ok_or_else(|| Error::new("NCM metadata length overflow"))?;
    if offset > data.len() {
        bail!("incomplete NCM metadata");
    }

    // 封面帧布局（参照 unlock-music ncm.go / ncmdump.rs）：
    // [5 字节间隔][frameLen:4][imageLen:4][图片数据][crc32:4][音频数据]，
    // 其中 frameLen = imageLen 字段 + 图片字节数，末尾 crc32 用 +8 显式跳过。
    offset = offset
        .checked_add(5)
        .ok_or_else(|| Error::new("NCM cover frame offset overflow"))?;
    let frame_len = read_u32_le(data, offset)? as usize;
    let audio_start = offset
        .checked_add(8)
        .and_then(|v| v.checked_add(frame_len))
        .ok_or_else(|| Error::new("NCM cover frame length overflow"))?;
    if audio_start > data.len() {
        bail!("incomplete NCM cover frame");
    }
    let mut audio = data[audio_start..].to_vec();
    for (i, b) in audio.iter_mut().enumerate() {
        *b ^= key_box[i & 0xff];
    }
    let format = sniff_audio(&audio)?;
    Ok((audio, format))
}

fn pkcs7_unpad(data: &[u8]) -> Result<Vec<u8>> {
    let Some(&last) = data.last() else {
        bail!("empty PKCS#7 data")
    };
    let n = last as usize;
    if n == 0 || n > 16 || n > data.len() || !data[data.len() - n..].iter().all(|b| *b as usize == n)
    {
        bail!("invalid PKCS#7 padding");
    }
    Ok(data[..data.len() - n].to_vec())
}

/// NCM 的 RC4 替代密钥流（key schedule + 变体 S-box 读取）。
fn ncm_key_box(key: &[u8]) -> [u8; 256] {
    let mut boxv = [0u8; 256];
    for (i, b) in boxv.iter_mut().enumerate() {
        *b = i as u8;
    }
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(boxv[i]).wrapping_add(key[i % key.len()]);
        boxv.swap(i, j as usize);
    }
    let mut out = [0u8; 256];
    for i in 0..256 {
        let si = boxv[(i + 1) & 0xff];
        let sj = boxv[(i + 1 + si as usize) & 0xff];
        out[i] = boxv[(si as usize + sj as usize) & 0xff];
    }
    out
}

/// 测试支撑（非业务 API，`#[doc(hidden)]`）：生成一个合成 NCM 文件
/// （加密 key + RC4 音频，布局与 [`decrypt_ncm`] 解析一致），
/// 供 CLI 集成测试做端到端解密验证。
#[doc(hidden)]
pub fn synthetic_ncm_for_test() -> Vec<u8> {
    let rc4_key: &[u8] = b"#14ljk_!\\]&0U<'(netease";
    let mut key_plain: Vec<u8> = b"neteasecloudmusic".to_vec();
    key_plain.extend_from_slice(rc4_key);
    let pad = 16 - key_plain.len() % 16;
    key_plain.extend(std::iter::repeat(pad as u8).take(pad));
    let mut key_blob = crate::aescrypto::aes128_ecb_encrypt(&NCM_CORE_KEY, &key_plain).unwrap();
    for b in &mut key_blob {
        *b ^= 0x64;
    }
    let boxv = ncm_key_box(rc4_key);
    let plain: Vec<u8> = {
        let mut v = b"fLaC\x00\x00\x00\x22".to_vec();
        v.extend((0..512u32).map(|i| i as u8).collect::<Vec<_>>());
        v
    };
    let audio: Vec<u8> = plain
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ boxv[i & 0xff])
        .collect();
    let image = [0xAAu8, 1, 2, 3, 4, 5, 6, 7, 8, 9];
    let mut out = Vec::new();
    out.extend_from_slice(b"CTENFDAM");
    out.extend_from_slice(&[0u8, 0]);
    out.extend_from_slice(&(key_blob.len() as u32).to_le_bytes());
    out.extend_from_slice(&key_blob);
    out.extend_from_slice(&0u32.to_le_bytes()); // 无元数据
    out.extend_from_slice(&[0u8; 5]);
    out.extend_from_slice(&((image.len() as u32 + 4) as u32).to_le_bytes());
    out.extend_from_slice(&(image.len() as u32).to_le_bytes());
    out.extend_from_slice(&image);
    out.extend_from_slice(&0x12345678u32.to_le_bytes());
    out.extend_from_slice(&audio);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- KWM：合成密文往返 ----

    #[test]
    fn kwm_decoder_round_trip() {
        let mut data = vec![0u8; 0x400];
        data[..16].copy_from_slice(KWM_MAGIC_1);
        data[0x18..0x20].copy_from_slice(&12345678u64.to_le_bytes());
        let plain = b"ID3 synthetic kwm payload";
        let key_int = 12345678u64.to_string();
        let mut key_text = Vec::with_capacity(32);
        for i in 0..32 {
            key_text.push(key_int.as_bytes()[i % key_int.len()]);
        }
        let mask: Vec<u8> = KWM_PREDEFINED_KEY
            .iter()
            .zip(key_text)
            .map(|(a, b)| a ^ b)
            .collect();
        let mut enc = plain.to_vec();
        for (i, b) in enc.iter_mut().enumerate() {
            *b ^= mask[i & 0x1f];
        }
        data.extend(enc);
        let (got, ext) = decrypt_kwm(&data).unwrap();
        assert_eq!(got, plain);
        assert_eq!(ext, "mp3");
    }

    // ---- NCM：按真实容器布局构造密文并解密 ----
    // 布局（参照 unlock-music ncm.go / ncmdump.rs）：
    //   CTENFDAM(8) gap(2) keyLen(4) key metaLen(4) meta gap(5)
    //   frameLen(4) imageLen(4) image crc32(4) audio

    fn build_ncm() -> Vec<u8> {
        let rc4_key: &[u8] = b"#14ljk_!\\]&0U<'(netease";
        let mut key_plain: Vec<u8> = b"neteasecloudmusic".to_vec();
        key_plain.extend_from_slice(rc4_key);
        let pad = 16 - key_plain.len() % 16;
        key_plain.extend(std::iter::repeat(pad as u8).take(pad));
        let mut key_blob = crate::aescrypto::aes128_ecb_encrypt(&NCM_CORE_KEY, &key_plain).unwrap();
        for b in &mut key_blob {
            *b ^= 0x64;
        }

        let boxv = ncm_key_box(rc4_key);
        let plain: Vec<u8> = {
            let mut v = b"fLaC\x00\x00\x00\x22".to_vec();
            v.extend((0..512u32).map(|i| i as u8).collect::<Vec<_>>());
            v
        };
        let audio: Vec<u8> = plain
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ boxv[i & 0xff])
            .collect();

        let image = [0xAAu8, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut out = Vec::new();
        out.extend_from_slice(b"CTENFDAM");
        out.extend_from_slice(&[0u8, 0]);
        out.extend_from_slice(&(key_blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&key_blob);
        out.extend_from_slice(&0u32.to_le_bytes()); // 无元数据
        out.extend_from_slice(&[0u8; 5]); // 封面前 5 字节间隔
        out.extend_from_slice(&((image.len() as u32 + 4) as u32).to_le_bytes()); // frameLen
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&image);
        out.extend_from_slice(&0x12345678u32.to_le_bytes()); // 图片后 crc32
        out.extend_from_slice(&audio);
        out
    }

    #[test]
    fn ncm_reference_layout_round_trip() {
        let file = build_ncm();
        let (audio, ext) = decrypt_ncm(&file).unwrap();
        assert_eq!(&audio[..4], b"fLaC", "audio keystream is misaligned");
        assert_eq!(ext, "flac");
    }

    #[test]
    fn ncm_truncated_file_is_rejected() {
        let file = build_ncm();
        // 在密钥数据中间截断 → 必须干净报错，不能 panic。
        let err = decrypt_ncm(&file[..30]).unwrap_err();
        assert!(!err.to_string().is_empty());
    }

    // ---- KGM v3：加密须按解密逆序（`b ^= b<<4` 非对合） ----

    fn build_kgm_v3(crypto_slot: u32) -> Vec<u8> {
        let mut file = vec![0u8; 0x40];
        file[..16].copy_from_slice(&KGM_MAGIC);
        file[0x10..0x14].copy_from_slice(&0x40u32.to_le_bytes());
        file[0x14..0x18].copy_from_slice(&3u32.to_le_bytes());
        file[0x18..0x1c].copy_from_slice(&crypto_slot.to_le_bytes());
        for (i, b) in [
            0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0x11, 0x22,
        ]
        .iter()
        .enumerate()
        {
            file[0x2c + i] = *b;
        }
        file
    }

    fn kgm_v3_plain() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend((0..512u32).map(|i| i as u8).collect::<Vec<_>>());
        v
    }

    fn kgm_v3_encrypt(plain: &[u8], file: &[u8]) -> Vec<u8> {
        let slot = kugou_md5(&[0x6c, 0x2c, 0x2f, 0x27]);
        let mut file_key = kugou_md5(&file[0x2c..0x3c]).to_vec();
        file_key.push(0x6b);
        let mut enc = plain.to_vec();
        for (i, byte) in enc.iter_mut().enumerate() {
            *byte ^= (i as u32 as u8)
                ^ ((i as u32 >> 8) as u8)
                ^ ((i as u32 >> 16) as u8)
                ^ ((i as u32 >> 24) as u8);
            *byte ^= slot[i % slot.len()];
            // `b ^= b<<4` 的逆运算：低半字节不变，高半字节异或低半字节。
            let lo = *byte & 0x0f;
            let hi = ((*byte >> 4) ^ lo) & 0x0f;
            *byte = (hi << 4) | lo;
            *byte ^= file_key[i % file_key.len()];
        }
        enc
    }

    #[test]
    fn kgm_v3_round_trip() {
        let mut file = build_kgm_v3(1);
        let plain = kgm_v3_plain();
        let enc = kgm_v3_encrypt(&plain, &file);
        file.extend_from_slice(&enc);
        let (audio, ext) = decrypt_bytes(&file, "song.kgm").unwrap();
        assert_eq!(audio, plain);
        assert_eq!(ext, "flac");
    }

    // ---- 酷狗概念版 .kge 与 .kgm 同为 KGM v3 容器 ----

    #[test]
    fn kge_routes_to_kgm_v3() {
        let mut file = build_kgm_v3(1);
        let plain = kgm_v3_plain();
        let enc = kgm_v3_encrypt(&plain, &file);
        file.extend_from_slice(&enc);
        let (audio, ext) = decrypt_bytes(&file, "song.kge").unwrap();
        assert_eq!(audio, plain);
        assert_eq!(ext, "flac");
    }

    #[test]
    fn kgm_v3_unknown_crypto_slot_is_rejected() {
        let mut file = build_kgm_v3(7);
        file.resize(0x48, 0); // 头部守卫要求 >= 0x44
        let err = decrypt_bytes(&file, "song.kgm").unwrap_err();
        assert!(err.to_string().contains("slot"));
    }

    // ---- 容器扩展名 / 嗅探 ----

    #[test]
    fn container_ext_strips_audio_suffix() {
        assert_eq!(container_ext("song.kgg.flac"), "kgg");
        assert_eq!(container_ext("song.ncm"), "ncm");
        assert_eq!(container_ext("MY.SONG.KWM"), "kwm");
        assert_eq!(container_ext("track.mflac"), "mflac");
    }

    #[test]
    fn sniff_ext_detects_common_audio() {
        assert_eq!(sniff_ext(b"fLaC...."), "flac");
        assert_eq!(sniff_ext(b"ID3...."), "mp3");
        assert_eq!(sniff_ext(&[0xFF, 0xFB, 0x90, 0x00]), "mp3");
        assert_eq!(sniff_ext(b"OggS...."), "ogg");
        assert_eq!(sniff_ext(b"random"), "bin");
    }

    // ---- KGM v5 / KGG：外部密钥路径（合成向量见 qmc.rs）----

    #[test]
    fn kgm_v5_round_trip_with_keys() {
        let (file, hash, ekey) = crate::qmc::synthetic_kgg_for_test();
        let mut keys = crate::qmc::KeyStore::default();
        keys.by_audio_id.insert(hash, ekey);
        let (audio, ext) = decrypt_bytes_with_keys(&file, "song.kgm", &keys).unwrap();
        assert_eq!(&audio[..4], b"fLaC");
        assert_eq!(ext, "flac");
    }

    #[test]
    fn kgg_round_trip_via_decrypt_bytes_with_keys() {
        let (file, hash, ekey) = crate::qmc::synthetic_kgg_for_test();
        let mut keys = crate::qmc::KeyStore::default();
        keys.by_audio_id.insert(hash, ekey);
        let (audio, _) = decrypt_bytes_with_keys(&file, "song.kgg", &keys).unwrap();
        assert_eq!(&audio[..4], b"fLaC");
    }

    #[test]
    fn kgm_v5_without_keys_errors_with_hint() {
        let (file, _hash, _ekey) = crate::qmc::synthetic_kgg_for_test();
        // decrypt_bytes（空密钥库）走 v5 路径时必须干净报错并提示密钥 flag。
        let err = decrypt_bytes(&file, "song.kgm").unwrap_err().to_string();
        assert!(err.contains("--ekey"), "got: {err}");
        assert!(err.contains("audio_hash="), "got: {err}");
    }

    #[test]
    fn qmc_self_contained_needs_no_keys() {
        // QMC 旧式尾部自带 ekey：decrypt_bytes（空密钥库）也能解。
        let file = crate::qmc::synthetic_qmc_for_test();
        let (audio, ext) = decrypt_bytes(&file, "song.qmcflac").unwrap();
        assert_eq!(&audio[..4], b"fLaC");
        assert_eq!(ext, "flac");
    }
}