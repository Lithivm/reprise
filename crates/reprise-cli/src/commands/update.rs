//! `reprise update`：检查新版 / 下载校验并安装 GUI 发行包。
//!
//! 薄壳：网络客户端与结果渲染；下载、SHA-256 校验、zip 解包全在
//! `reprise_runtime::update`。CLI 不替换自身，只把发行包中的 `Reprise.exe`
//! 安装到 `--install-dir`（默认当前工作目录），避免把 GUI 覆盖到 CLI 二进制上。

use std::path::Path;

use serde_json::{json, Value};

use reprise_net::error::{Error, Result};
use reprise_net::http::HttpStream;
use reprise_net::UreqClient;
use reprise_runtime::update::{self, UpdateInfo};

use crate::cli::{UpdateArgs, UpdateCommand};
use crate::output::{emit_action_output, exit_codes};

#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::io::Write;
#[cfg(test)]
use reprise_net::http::HttpError;

pub fn execute(args: &UpdateArgs, json: bool, quiet: bool) -> Result<i32> {
    match &args.command {
        UpdateCommand::Check(a) => check(a.proxy.as_deref(), json, quiet),
        UpdateCommand::Install(a) => install(a, json, quiet),
    }
}

fn build_http(proxy: Option<&str>) -> Result<UreqClient> {
    match proxy {
        Some(url) => UreqClient::with_proxy_url(url),
        None => Ok(UreqClient::new()),
    }
}

fn info_json(info: &UpdateInfo) -> Value {
    json!({
        "current": info.current,
        "latest": info.latest,
        "has_new": info.has_new,
        "tag": info.tag,
        "release_url": info.release_url,
        "asset": info.asset.as_ref().map(|a| json!({
            "name": a.name,
            "url": a.url,
            "sha256": a.sha256,
        })),
    })
}

fn check(proxy: Option<&str>, json: bool, quiet: bool) -> Result<i32> {
    let http = build_http(proxy)?;
    let info = update::check_for_update(&http).map_err(Error::new)?;
    let summary = if info.has_new {
        format!("new version {} (current {})", info.latest, info.current)
    } else {
        format!("up to date ({})", info.current)
    };
    emit_action_output(json, quiet, &info_json(&info), &summary);
    Ok(exit_codes::OK)
}

fn install(
    args: &crate::cli::UpdateInstallArgs,
    json: bool,
    quiet: bool,
) -> Result<i32> {
    if !args.yes {
        return Err(Error::new("update install replaces Reprise.exe; pass --yes to confirm"));
    }
    let http = build_http(args.proxy.as_deref())?;
    let info = update::check_for_update(&http).map_err(Error::new)?;
    if !info.has_new && !args.force {
        let mut payload = info_json(&info);
        payload["installed"] = json!(false);
        emit_action_output(json, quiet, &payload, &format!("up to date ({})", info.current));
        return Ok(exit_codes::OK);
    }
    let install_dir = match args.install_dir.as_deref() {
        Some(raw) => Path::new(raw).to_path_buf(),
        None => std::env::current_dir()
            .map_err(|e| Error::new(format!("cannot resolve cwd: {e}")))?,
    };
    let payload = install_update(&http, &info, &install_dir, quiet)?;
    let summary = format!(
        "installed {} → {}",
        info.latest,
        payload["path"].as_str().unwrap_or("")
    );
    emit_action_output(json, quiet, &payload, &summary);
    Ok(exit_codes::OK)
}

/// 下载、校验并把 `Reprise.exe` 安装到 `install_dir`；返回可序列化的结果。
/// 独立出来以便离线注入 `HttpStream` 做测试。
pub fn install_update(
    http: &dyn HttpStream,
    info: &UpdateInfo,
    install_dir: &Path,
    quiet: bool,
) -> Result<Value> {
    let mut last_percent = None::<u32>;
    let mut progress = |done: u64, total: Option<u64>| {
        if quiet {
            return;
        }
        let percent = total.map(|total| (done * 100 / total.max(1)) as u32);
        if percent != last_percent {
            last_percent = percent;
            match percent {
                Some(p) => eprintln!("update download: {p}%"),
                None => eprintln!("update download: {done} bytes"),
            }
        }
    };
    let staged = update::download_and_stage(http, info, install_dir, &mut progress)
        .map_err(Error::new)?;
    let bytes = std::fs::metadata(&staged)
        .map(|m| m.len())
        .map_err(|e| Error::new(format!("read staged exe: {e}")))?;
    let target = install_dir.join(update::EXE_NAME);
    let old = install_dir.join(format!("{}.old", update::EXE_NAME));
    if target.exists() {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old)
            .map_err(|e| Error::new(format!("backup {}: {e}", target.display())))?;
    }
    if let Err(error) = std::fs::copy(&staged, &target) {
        if old.exists() {
            let _ = std::fs::rename(&old, &target);
        }
        return Err(Error::new(format!("install {}: {error}", target.display())));
    }
    let mut payload = info_json(info);
    payload["installed"] = json!(true);
    payload["path"] = json!(target.to_string_lossy());
    payload["bytes"] = json!(bytes);
    Ok(payload)
}

/// 供测试注入的最小流式客户端（实现 `HttpStream`）。
#[cfg(test)]
pub(crate) struct BytesStream(pub Vec<u8>);

#[cfg(test)]
impl HttpStream for BytesStream {
    fn stream_from(
        &self,
        _url: &str,
        _headers: &BTreeMap<String, String>,
        _start: u64,
        writer: &mut dyn Write,
    ) -> std::result::Result<u64, HttpError> {
        writer
            .write_all(&self.0)
            .map_err(|e| HttpError::new(e.to_string()))?;
        Ok(self.0.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn fake_exe() -> Vec<u8> {
        let mut bytes = vec![0x90u8; 256];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        bytes[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes
    }

    fn build_zip(name: &str, data: &[u8]) -> Vec<u8> {
        let name = name.as_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);

        let cd_offset = out.len();
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(name);
        let cd_size = out.len() - cd_offset;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn info_for(zip: &[u8]) -> UpdateInfo {
        UpdateInfo {
            current: "0.3.0".into(),
            latest: "0.3.1".into(),
            has_new: true,
            tag: "v0.3.1".into(),
            release_url: String::new(),
            asset: Some(reprise_runtime::update::ReleaseAsset {
                name: update::ASSET_NAME.into(),
                url: "https://example.test/update.zip".into(),
                sha256: Some(hex(Sha256::digest(zip))),
            }),
        }
    }

    fn hex(bytes: impl AsRef<[u8]>) -> String {
        bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn install_update_verifies_and_replaces_exe_with_backup() {
        let exe = fake_exe();
        let zip = build_zip(update::EXE_NAME, &exe);
        let dir = std::env::temp_dir().join(format!("reprise-cli-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = b"old exe";
        std::fs::write(dir.join(update::EXE_NAME), old).unwrap();

        let payload = install_update(&BytesStream(zip.clone()), &info_for(&zip), &dir, true).unwrap();
        assert_eq!(payload["installed"], true);
        assert_eq!(payload["bytes"].as_u64(), Some(exe.len() as u64));
        assert_eq!(std::fs::read(dir.join(update::EXE_NAME)).unwrap(), exe);
        assert_eq!(std::fs::read(dir.join(format!("{}.old", update::EXE_NAME))).unwrap(), old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_update_rejects_bad_digest() {
        let zip = build_zip(update::EXE_NAME, &fake_exe());
        let dir = std::env::temp_dir().join(format!("reprise-cli-update-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut info = info_for(&zip);
        info.asset.as_mut().unwrap().sha256 = Some("0".repeat(64));
        assert!(install_update(&BytesStream(zip), &info, &dir, true).is_err());
        assert!(!dir.join(update::EXE_NAME).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
