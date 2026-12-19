//! `reprise classic derive/decrypt`：hiro `cli.py` `_classic_derive`/`_classic_decrypt`。
//!
//! 离线 Classic 工具：从 sinf2 DER 推导 AES-128 密钥/IV，或解密非碎片化
//! Classic MP4/M4V/M4P。种子来源 `--d80`（384 字节种子文件）或 `--state`
//! （复用 Runtime 的 account material + media_d80.bin + env 构造）。
//!
//! `classic media-d80`（种子管理）留 WP6-3。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use reprise_crypto::classic::derive_track_key_iv;
use reprise_crypto::classic_seed::{validate_account_material, ClassicSeedContext};
use reprise_crypto::mp4::decrypt_classic_mp4;
use reprise_net::error::{Error, Result};
use reprise_runtime::port::load_profile;
use reprise_runtime::runtime::{read_media_d80_env, read_media_d80_file, Runtime};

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
        return Ok(runtime
            .classic_seed_ctx
            .into_inner()
            .unwrap_or_else(|poisoned| poisoned.into_inner()));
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

/// `reprise classic media-d80`：每账号 384 字节 Classic 媒体种子管理
/// （hiro `_classic_media_d80`）。`--set` 安装种子；缺省为诊断 show。
///
/// show 优先级：`<state>/media_d80.bin` → env（HIRO_MEDIA_D80/_FILE）→
/// 动态（IC-Info.sids + device.json，按 sinf2 派生、无单一种子可打印）。
/// 进程级绑定在 CLI 上下文不适用，省略。
pub fn media_d80(args: &ClassicMediaD80Args, json: bool, quiet: bool) -> Result<i32> {
    let state_dir = PathBuf::from(&args.state);
    let stored = state_dir.join("media_d80.bin");

    // --set：安装种子文件。
    if let Some(set_path) = args.set.as_deref() {
        let source = Path::new(set_path);
        if !source.is_file() {
            return Err(Error::new(format!(
                "seed file not found (path={})",
                source.display()
            )));
        }
        let raw = read_media_d80_file(source)?;
        std::fs::create_dir_all(&state_dir)
            .map_err(|e| Error::new(format!("create {}: {e}", state_dir.display())))?;
        std::fs::write(&stored, &raw)
            .map_err(|e| Error::new(format!("write {}: {e}", stored.display())))?;
        let payload = json!({
            "stored": stored.display().to_string(),
            "bytes": raw.len(),
            "seed": hex_encode(&raw),
        });
        emit_action_output(
            json,
            quiet,
            &payload,
            &format!(
                "classic media-d80: installed {} B -> {}",
                raw.len(),
                stored.display()
            ),
        );
        return Ok(0);
    }

    // show：动态校验 + 静态 fallback + env。
    let sids_path = state_dir.join("IC-Info.sids");
    let device_path = state_dir.join("device.json");
    let mut dynamic_ok = false;
    let mut dynamic_error: Option<String> = None;
    if sids_path.is_file() && device_path.is_file() {
        match validate_dynamic_material(&sids_path, &device_path) {
            Ok(_) => dynamic_ok = true,
            Err(e) => dynamic_error = Some(e.to_string()),
        }
    }

    let mut current: Option<Vec<u8>> = None;
    let mut fallback_source = "unconfigured".to_owned();
    let mut stored_error: Option<String> = None;
    if stored.is_file() {
        match read_media_d80_file(&stored) {
            Ok(seed) => {
                current = Some(seed);
                fallback_source = "account file".to_owned();
            }
            Err(e) => stored_error = Some(e.to_string()),
        }
    }
    if current.is_none() {
        match read_media_d80_env() {
            Ok((Some(seed), Some(src))) => {
                current = Some(seed);
                fallback_source = src;
            }
            Ok(_) => {}
            Err(e) => {
                if stored_error.is_none() {
                    stored_error = Some(e.to_string());
                }
            }
        }
    }

    let effective_source = if dynamic_ok {
        "dynamic (IC-Info.sids)"
    } else {
        fallback_source.as_str()
    };
    let effective_seed = if dynamic_ok { None } else { current.clone() };
    let payload = json!({
        "source": effective_source,
        "stored": if stored.is_file() { Value::String(stored.display().to_string()) } else { Value::Null },
        "stored_error": stored_error,
        "account_sids": if dynamic_ok { Value::String(sids_path.display().to_string()) } else { Value::Null },
        "account_sids_error": dynamic_error,
        "fallback_source": fallback_source,
        "fallback_seed": current.as_deref().map(hex_encode),
        "bytes": effective_seed.as_ref().map(|s| s.len()).unwrap_or(0),
        "seed": effective_seed.as_deref().map(hex_encode),
    });

    let seed_desc = if dynamic_ok {
        format!("per-sinf2 seed (fallback: {fallback_source})")
    } else if let Some(s) = effective_seed.as_ref() {
        let head = hex_encode(&s[..8.min(s.len())]);
        let tail = hex_encode(&s[s.len().saturating_sub(8)..]);
        format!("{head}...{tail}")
    } else {
        "none".to_owned()
    };
    let mut diagnostics: Vec<String> = Vec::new();
    if let Some(err) = &dynamic_error {
        diagnostics.push(format!("invalid IC-Info.sids/device.json: {err}"));
    }
    if let Some(err) = &stored_error {
        diagnostics.push(format!("invalid media_d80.bin: {err}"));
    }
    let diag_suffix = if diagnostics.is_empty() {
        String::new()
    } else {
        format!(" ({})", diagnostics.join("; "))
    };
    emit_action_output(
        json,
        quiet,
        &payload,
        &format!("classic media-d80: {effective_source} | {seed_desc}{diag_suffix}"),
    );
    Ok(0)
}

/// 校验动态 account material（IC-Info.sids + device.json）。
fn validate_dynamic_material(sids_path: &Path, device_path: &Path) -> Result<()> {
    let sids = std::fs::read(sids_path)
        .map_err(|e| Error::new(format!("read {}: {e}", sids_path.display())))?;
    let profile = load_profile(&device_path.to_string_lossy())?;
    validate_account_material(&sids, &profile.android_id, &profile.state.profile_data)?;
    Ok(())
}