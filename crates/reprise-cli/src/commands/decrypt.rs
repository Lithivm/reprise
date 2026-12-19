//! `reprise decrypt`：解密中文平台本地缓存文件
//! （NCM/KWM/KGM v3/KGE/QMC/KGM v5/KGG）为可播放音频。
//!
//! 业务逻辑在 `reprise_crypto::chinese` / `reprise_crypto::qmc`（纯计算、无 IO）；
//! 本命令是薄壳：组装密钥库（KGM v5/KGG 需要）→ 读取输入文件 → 调用解密 →
//! 写出输出（文件名 = 输入 stem + 嗅探出的扩展名）。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use reprise_crypto::qmc::KeyStore;
use reprise_net::error::{Error, Result};

use crate::cli::DecryptArgs;
use crate::output::{emit_action_output, exit_codes};

/// `reprise decrypt` 主流程：逐个解密输入，汇总结果；任一失败则退出码 1。
pub fn execute(args: &DecryptArgs, json: bool, quiet: bool) -> Result<i32> {
    let out_dir = args.out.as_deref().map(PathBuf::from);
    // 密钥库组装失败（路径不存在 / JSON 非法等）属命令级错误，直接退出。
    let keys = build_keystore(args)?;
    let mut results: Vec<Value> = Vec::new();
    let mut decrypted = 0usize;
    let mut failed = 0usize;

    for input in &args.inputs {
        match decrypt_one(Path::new(input), out_dir.as_deref(), args.overwrite, &keys) {
            Ok((out_path, format, bytes)) => {
                decrypted += 1;
                results.push(json!({
                    "input": input,
                    "output": out_path.display().to_string(),
                    "format": format,
                    "bytes": bytes,
                }));
            }
            Err(error) => {
                failed += 1;
                results.push(json!({
                    "input": input,
                    "error": error.to_string(),
                }));
            }
        }
    }

    let summary = json!({
        "total": args.inputs.len(),
        "decrypted": decrypted,
        "failed": failed,
        "results": results,
    });
    emit_action_output(json, quiet, &summary, &format_decrypt(&summary));
    if failed > 0 {
        Ok(exit_codes::ACTION_FAILED)
    } else {
        Ok(exit_codes::OK)
    }
}

/// 从 CLI flag 组装密钥库：`--mmkv` / `--keys-json` 填入映射表（后者覆盖前者），
/// `--ekey` / `--ekey-file` 设回退 ekey（后者覆盖前者）。查表时映射表优先、回退 ekey 兜底。
fn build_keystore(args: &DecryptArgs) -> Result<KeyStore> {
    let mut keys = KeyStore::default();
    if let Some(path) = &args.mmkv {
        let data = std::fs::read(path).map_err(|e| {
            Error::new(format!("read mmkv failed (path={path}: {e})"))
        })?;
        keys.by_audio_id
            .extend(reprise_crypto::qmc::parse_mmkv_ekey_map(&data));
    }
    if let Some(path) = &args.keys_json {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("read keys-json failed (path={path}: {e})")))?;
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| Error::new(format!("invalid keys-json (path={path}: {e})")))?;
        let obj = value
            .as_object()
            .ok_or_else(|| Error::new("keys-json must be a JSON object {\"<audio_hash>\": \"<ekey>\"}"))?;
        for (hash, ekey) in obj {
            let ekey = ekey.as_str().ok_or_else(|| {
                Error::new(format!("keys-json value for {hash:?} must be a string"))
            })?;
            keys.by_audio_id.insert(hash.clone(), ekey.to_owned());
        }
    }
    if let Some(ekey) = &args.ekey {
        keys.ekey = Some(ekey.trim().to_owned());
    }
    if let Some(path) = &args.ekey_file {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::new(format!("read ekey-file failed (path={path}: {e})")))?;
        keys.ekey = Some(text.trim().to_owned());
    }
    Ok(keys)
}

/// 解密单个文件：读取 → 解密 → 写出到 `out_dir/stem.ext`（或输入所在目录）。
fn decrypt_one(
    path: &Path,
    out_dir: Option<&Path>,
    overwrite: bool,
    keys: &KeyStore,
) -> Result<(PathBuf, String, usize)> {
    if !path.is_file() {
        return Err(Error::new(format!(
            "input file not found (path={})",
            path.display()
        )));
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let data = std::fs::read(path)
        .map_err(|e| Error::new(format!("read failed (path={}: {e})", path.display())))?;
    // crypto::Error 经 reprised-net 的 From 自动转换。
    let (audio, format) = reprise_crypto::chinese::decrypt_bytes_with_keys(&data, filename, keys)?;

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
    let out_path = match out_dir {
        Some(dir) => dir.join(format!("{stem}.{format}")),
        None => path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{stem}.{format}")),
    };
    if out_path.exists() && !overwrite {
        return Err(Error::new(format!(
            "output already exists (use --overwrite to replace: {})",
            out_path.display()
        )));
    }
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::new(format!("create output dir failed: {e}")))?;
        }
    }
    std::fs::write(&out_path, &audio)
        .map_err(|e| Error::new(format!("write failed (path={}: {e})", out_path.display())))?;
    Ok((out_path, format, audio.len()))
}

/// 单行人类可读摘要。
fn format_decrypt(summary: &Value) -> String {
    let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
    let decrypted = summary.get("decrypted").and_then(Value::as_u64).unwrap_or(0);
    let failed = summary.get("failed").and_then(Value::as_u64).unwrap_or(0);
    if failed > 0 {
        format!("decrypt: {decrypted}/{total} file(s) decrypted, {failed} failed")
    } else {
        format!("decrypt: {decrypted}/{total} file(s) decrypted")
    }
}

