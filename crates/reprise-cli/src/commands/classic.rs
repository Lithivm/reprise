//! `reprise classic derive/decrypt`：hiro `cli.py` `_classic_derive`/`_classic_decrypt`。
//!
//! 离线 Classic 工具：从 sinf2 DER 推导 AES-128 密钥/IV，或解密非碎片化
//! Classic MP4/M4V/M4P。种子来源 `--d80`（384 字节种子文件）或 `--state`
//! （复用 Runtime 的 account material + media_d80.bin + env 构造）。
//!
//! `classic media-d80`（种子管理）留 WP6-3。

use std::path::Path;

use serde_json::{json, Value};

use reprise_crypto::classic::derive_track_key_iv;
use reprise_crypto::classic_seed::ClassicSeedContext;
use reprise_crypto::mp4::decrypt_classic_mp4;
use reprise_net::error::{Error, Result};
use reprise_runtime::runtime::{read_media_d80_file, Runtime};

use crate::cli::{ClassicDecryptArgs, ClassicDeriveArgs, ClassicMediaD80Args};
use crate::output::emit_action_output;

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn hex_decode(text: &str, label: &str) -> Result<Vec<u8>> {
    let text = text.trim();
    if text.len() % 2 != 0 {
        return Err(Error::new(format!("invalid {label}: odd hex length")));
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    for i in (0..text.len()).step_by(2) {
        let hi = (bytes[i] as char)
            .to_digit(16)
            .ok_or_else(|| Error::new(format!("invalid {label}: bad hex char")))?;
        let lo = (bytes[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| Error::new(format!("invalid {label}: bad hex char")))?;
        out.push((hi * 16 + lo) as u8);
    }
    Ok(out)
}

/// 从 `--d80` 或 `--state` 构造种子上下文（hiro `_seed_context_from_args`）。
fn build_seed_context(state: Option<&str>, d80: Option<&str>) -> Result<ClassicSeedContext> {
    if let Some(d80_path) = d80 {
        let path = Path::new(d80_path);
        if !path.is_file() {
            return Err(Error::new(format!(
                "d80 seed file not found (path={})",
                path.display()
            )));
        }
        let seed = read_media_d80_file(path)?;
        return Ok(ClassicSeedContext::new().with_fallback_seed(&seed)?);
    }
    if let Some(state_dir) = state {
        let path = Path::new(state_dir);
        if !path.is_dir() {
            return Err(Error::new(format!(
                "state directory not found (path={})",
                path.display()
            )));
        }
        // 复用 Runtime 的种子构造（account material + media_d80.bin + env）。
        let runtime = Runtime::create(state_dir)?;
        return Ok(runtime.classic_seed_ctx);
    }
    Ok(ClassicSeedContext::new())
}

fn resolve_seed(seed_ctx: &ClassicSeedContext, sinf2: &[u8]) -> Result<Vec<u8>> {
    seed_ctx
        .resolve_seed(sinf2)?
        .ok_or_else(|| Error::new("no Classic seed available (provide --state or --d80)"))
}

/// `reprise classic derive`：从 sinf2 推导单轨道密钥/IV。
pub fn derive(args: &ClassicDeriveArgs, json: bool, quiet: bool) -> Result<i32> {
    let sinf2_path = Path::new(&args.sinf2);
    if !sinf2_path.is_file() {
        return Err(Error::new(format!(
            "sinf2 file not found (path={})",
            sinf2_path.display()
        )));
    }
    let sinf2 = std::fs::read(sinf2_path)
        .map_err(|e| Error::new(format!("read {}: {e}", sinf2_path.display())))?;
    let seed_ctx = build_seed_context(args.state.as_deref(), args.d80.as_deref())?;
    let seed = resolve_seed(&seed_ctx, &sinf2)?;
    let (key, iv, steps) = derive_track_key_iv(&sinf2, &args.track, &seed)?;
    let key_hex = hex_encode(&key);
    let iv_hex = hex_encode(&iv);
    let payload = json!({
        "track": args.track,
        "key": key_hex,
        "iv": iv_hex,
        "steps": steps,
        "sinf2_bytes": sinf2.len(),
    });
    emit_action_output(
        json,
        quiet,
        &payload,
        &format!(
            "classic derive: track={} | key={key_hex} | iv={iv_hex} | sinf2={} B",
            args.track,
            sinf2.len()
        ),
    );
    Ok(0)
}

/// `reprise classic decrypt`：离线解密非碎片化 Classic 容器。
pub fn decrypt(args: &ClassicDecryptArgs, json: bool, quiet: bool) -> Result<i32> {
    let src = Path::new(&args.input);
    if !src.is_file() {
        return Err(Error::new(format!(
            "input file not found (path={})",
            src.display()
        )));
    }
    let target = Path::new(&args.out);
    if target.exists() && !args.overwrite {
        return Err(Error::new(format!(
            "output file exists (path={}); use --overwrite",
            target.display()
        )));
    }

    let seed_ctx = build_seed_context(args.state.as_deref(), args.d80.as_deref())?;
    let mut keys: Vec<(&str, Vec<u8>, Vec<u8>)> = Vec::new();

    // --keys-json：tracks.{audio,video,subtitle}.{key,iv}
    if let Some(path) = args.keys_json.as_deref() {
        let meta_path = Path::new(path);
        if !meta_path.is_file() {
            return Err(Error::new(format!(
                "keys JSON file not found (path={})",
                meta_path.display()
            )));
        }
        let text = std::fs::read_to_string(meta_path)
            .map_err(|e| Error::new(format!("read {}: {e}", meta_path.display())))?;
        let meta: Value = serde_json::from_str(&text)
            .map_err(|e| Error::new(format!("invalid keys JSON {}: {e}", meta_path.display())))?;
        let tracks_map = meta.get("tracks").unwrap_or(&meta);
        for name in ["audio", "video", "subtitle"] {
            if let Some(entry) = tracks_map.get(name).and_then(Value::as_object) {
                if let (Some(k), Some(v)) = (
                    entry.get("key").and_then(Value::as_str),
                    entry.get("iv").and_then(Value::as_str),
                ) {
                    keys.push((
                        name,
                        hex_decode(k, "keys-json key")?,
                        hex_decode(v, "keys-json iv")?,
                    ));
                }
            }
        }
    }

    // 逐轨道 sinf2（推导）+ key/iv hex
    for (name, sinf2_arg, key_arg, iv_arg) in [
        (
            "audio",
            args.audio_sinf2.as_deref(),
            args.audio_key.as_deref(),
            args.audio_iv.as_deref(),
        ),
        (
            "video",
            args.video_sinf2.as_deref(),
            args.video_key.as_deref(),
            args.video_iv.as_deref(),
        ),
        (
            "subtitle",
            args.subtitle_sinf2.as_deref(),
            args.subtitle_key.as_deref(),
            args.subtitle_iv.as_deref(),
        ),
    ] {
        if let Some(sinf2_path) = sinf2_arg {
            let p = Path::new(sinf2_path);
            if !p.is_file() {
                return Err(Error::new(format!(
                    "{name} sinf2 file not found (path={})",
                    p.display()
                )));
            }
            let sinf2 =
                std::fs::read(p).map_err(|e| Error::new(format!("read {}: {e}", p.display())))?;
            let seed = resolve_seed(&seed_ctx, &sinf2)?;
            let (key, iv, _) = derive_track_key_iv(&sinf2, name, &seed)?;
            keys.push((name, key.to_vec(), iv.to_vec()));
        }
        if key_arg.is_some() || iv_arg.is_some() {
            let (Some(k), Some(v)) = (key_arg, iv_arg) else {
                return Err(Error::new(format!(
                    "--{name}-key and --{name}-iv must be supplied together"
                )));
            };
            keys.push((
                name,
                hex_decode(k, &format!("--{name}-key"))?,
                hex_decode(v, &format!("--{name}-iv"))?,
            ));
        }
    }

    if keys.is_empty() {
        return Err(Error::new(
            "no keys provided (use --keys-json, --audio/video/subtitle-sinf2, or --*-key/--*-iv)",
        ));
    }

    let data =
        std::fs::read(src).map_err(|e| Error::new(format!("read {}: {e}", src.display())))?;
    let keys_ref: Vec<(&str, &[u8], &[u8])> = keys
        .iter()
        .map(|(n, k, iv)| (*n, k.as_slice(), iv.as_slice()))
        .collect();
    let (output, stats) = decrypt_classic_mp4(&data, &keys_ref, !args.keep_boxes)?;
    std::fs::write(target, &output)
        .map_err(|e| Error::new(format!("write {}: {e}", target.display())))?;

    let payload = json!({
        "input": src.display().to_string(),
        "output": target.display().to_string(),
        "bytes": output.len(),
        "total_bytes": stats.total_bytes,
        "tracks_decrypted": serde_json::to_value(&stats.tracks_decrypted).unwrap_or(Value::Null),
    });
    emit_action_output(
        json,
        quiet,
        &payload,
        &format!(
            "classic decrypt: {} -> {} ({} B)",
            src.display(),
            target.display(),
            output.len()
        ),
    );
    Ok(0)
}

/// `reprise classic media-d80`：种子管理（WP6-3 实现）。
pub fn media_d80(_args: &ClassicMediaD80Args) -> Result<i32> {
    Err(Error::new("classic media-d80 尚未实现（计划 WP6-3）"))
}