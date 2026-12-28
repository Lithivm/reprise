//! 软件内更新：GitHub Release 检查、zip 校验、Windows 自替换与重启。
//!
//! 安全检查：
//! - 检查更新只读；真正下载/替换只在用户点击后执行。
//! - 版本/资源摘要优先走 `releases/latest` 302 + expanded_assets HTML（不耗 API 配额），
//!   失败或摘要缺失时回退 GitHub API。
//! - 没有 sha256 摘要则拒绝更新（fail-closed）。
//! - 只解出白名单里的可执行文件并校验 PE 头；替换失败立即恢复 `.old`。
//! - 新进程成功启动后由启动清理删除 `.old` 与暂存目录（不提供手动回滚入口）。

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reprise_net::http::{HttpGet, HttpResponse, HttpStream, UreqClient};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const REPO: &str = "Lithivm/reprise";
pub const ASSET_NAME: &str = "reprise-windows-x64.zip";
pub const EXE_NAME: &str = "Reprise.exe";
const UPDATE_DIR: &str = "update";
const MAX_ZIP_BYTES: usize = 256 * 1024 * 1024;
const MAX_EXE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub has_new: bool,
    pub tag: String,
    pub release_url: String,
    pub asset: Option<ReleaseAsset>,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn headers(accept: &str) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    headers.insert(
        "User-Agent".into(),
        format!("Reprise/{}", current_version()),
    );
    headers.insert("Accept".into(), accept.into());
    headers
}

fn header<'a>(response: &'a HttpResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn version_nums(version: &str) -> [u64; 3] {
    let mut out = [0u64; 3];
    let core = version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    for (index, part) in core.split('.').take(3).enumerate() {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        out[index] = digits.parse().unwrap_or(0);
    }
    out
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    version_nums(latest) > version_nums(current)
}

fn github_latest_url() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

fn expanded_assets_url(tag: &str) -> String {
    format!("https://github.com/{REPO}/releases/expanded_assets/{tag}")
}

fn api_latest_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

fn download_url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/{tag}/{name}")
}

fn tag_from_location(location: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let index = location.rfind(marker)?;
    let tag = location[index + marker.len()..]
        .trim()
        .trim_end_matches('/')
        .trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_owned())
    }
}

fn html_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

fn find_asset(assets: &[ReleaseAsset], name: &str) -> Option<ReleaseAsset> {
    assets.iter().find(|asset| asset.name == name).cloned()
}

/// 解析 GitHub `expanded_assets/<tag>` HTML 中的 zip 资源与 sha256 摘要。
pub fn parse_expanded_assets(html: &str) -> Vec<ReleaseAsset> {
    let mut digests = BTreeMap::new();
    let mut cursor = html;
    while let Some(index) = cursor.find("clipboard-button-sha256:") {
        let after = &cursor[index + "clipboard-button-sha256:".len()..];
        if after.len() >= 64 && after.as_bytes()[..64].iter().all(u8::is_ascii_hexdigit) {
            let digest = after[..64].to_ascii_lowercase();
            if let Some(label_pos) = after.find("aria-label=\"Copy to clipboard digest for ") {
                let label = &after[label_pos + "aria-label=\"Copy to clipboard digest for ".len()..];
                if let Some(end) = label.find('"') {
                    digests.insert(html_unescape(label[..end].trim()), digest);
                }
            }
        }
        cursor = &after[1..];
    }

    let mut assets = Vec::new();
    let mut cursor = html;
    while let Some(index) = cursor.find("href=\"") {
        let after = &cursor[index + "href=\"".len()..];
        let Some(end) = after.find('"') else {
            break;
        };
        let href = html_unescape(&after[..end]);
        if let Some(download_index) = href.find("/releases/download/") {
            let path = &href[download_index..];
            if let Some(name) = path.rsplit('/').next() {
                if name.to_ascii_lowercase().ends_with(".zip") {
                    let url = if href.starts_with("http") {
                        href.clone()
                    } else {
                        format!("https://github.com{href}")
                    };
                    if !assets.iter().any(|existing: &ReleaseAsset| existing.name == name) {
                        assets.push(ReleaseAsset {
                            name: name.to_owned(),
                            url,
                            sha256: digests.get(name).cloned(),
                        });
                    }
                }
            }
        }
        cursor = after;
    }
    assets
}

/// 解析 GitHub API `/releases/latest` 响应。
pub fn parse_api_release(body: &[u8]) -> Result<(String, Option<ReleaseAsset>), String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|error| format!("解析 GitHub 响应失败: {error}"))?;
    let tag = value
        .get("tag_name")
        .and_then(Value::as_str)
        .filter(|tag| !tag.trim().is_empty())
        .ok_or_else(|| "GitHub Release 缺少 tag_name".to_owned())?
        .to_owned();
    let asset = value
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| {
            assets.iter().find(|asset| {
                asset.get("name").and_then(Value::as_str) == Some(ASSET_NAME)
            })
        })
        .map(|asset| ReleaseAsset {
            name: ASSET_NAME.to_owned(),
            url: asset
                .get("browser_download_url")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| download_url(&tag, ASSET_NAME)),
            sha256: asset
                .get("digest")
                .and_then(Value::as_str)
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(str::to_ascii_lowercase),
        });
    Ok((tag, asset))
}

fn parse_api_tag_and_asset(body: &[u8]) -> Result<(String, Option<ReleaseAsset>), String> {
    parse_api_release(body)
}

fn fetch_from_html(http: &UreqClient, tag: &str) -> Option<ReleaseAsset> {
    let response = http
        .get(&expanded_assets_url(tag), &headers("text/html"), None)
        .ok()?;
    if response.status != 200 {
        return None;
    }
    let html = String::from_utf8_lossy(&response.body);
    let assets = parse_expanded_assets(&html);
    find_asset(&assets, ASSET_NAME)
}

fn fetch_from_api(http: &UreqClient) -> Result<(String, Option<ReleaseAsset>), String> {
    let response = http
        .get(
            &api_latest_url(),
            &headers("application/vnd.github+json"),
            None,
        )
        .map_err(|error| format!("无法连接 GitHub: {error}"))?;
    if response.status != 200 {
        return Err(format!("GitHub API HTTP {}", response.status));
    }
    parse_api_tag_and_asset(&response.body)
}

fn fetch_latest_release(http: &UreqClient) -> Result<(String, Option<ReleaseAsset>), String> {
    let redirect_tag = http
        .get_no_redirect(&github_latest_url(), &headers("text/html"))
        .ok()
        .and_then(|response| {
            if (300..400).contains(&response.status) {
                header(&response, "location")
                    .and_then(tag_from_location)
                    .map(|tag| tag.to_owned())
            } else {
                None
            }
        });

    let mut asset = redirect_tag
        .as_deref()
        .and_then(|tag| fetch_from_html(http, tag));

    if redirect_tag.is_some() && asset.as_ref().is_some_and(|asset| asset.sha256.is_some()) {
        return Ok((redirect_tag.unwrap(), asset));
    }

    match fetch_from_api(http) {
        Ok((api_tag, api_asset)) => {
            let tag = redirect_tag.unwrap_or(api_tag);
            if asset.is_none() || asset.as_ref().is_some_and(|asset| asset.sha256.is_none()) {
                asset = api_asset;
            }
            Ok((tag, asset))
        }
        Err(error) => {
            if let Some(tag) = redirect_tag {
                Ok((tag, asset))
            } else {
                Err(error)
            }
        }
    }
}

/// 检查最新 Release（只读，不下载、不替换）。
pub fn check_for_update(http: &UreqClient) -> Result<UpdateInfo, String> {
    let (tag, mut asset) = fetch_latest_release(http)?;
    if asset.is_none() {
        let url = download_url(&tag, ASSET_NAME);
        asset = Some(ReleaseAsset {
            name: ASSET_NAME.to_owned(),
            url,
            sha256: None,
        });
    }
    let current = current_version().to_owned();
    let latest = tag.trim_start_matches(['v', 'V']).to_owned();
    let has_new = is_newer(&tag, &current);
    Ok(UpdateInfo {
        current,
        has_new,
        latest,
        tag: tag.clone(),
        release_url: format!("https://github.com/{REPO}/releases/tag/{tag}"),
        asset,
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 校验 zip 与 sha256，解出白名单内的 exe 到 `<install_dir>/update/`。
/// `progress` 随下载逐块回调 `(已下载字节, 预期总字节)`。
pub fn download_and_stage(
    http: &dyn HttpStream,
    info: &UpdateInfo,
    install_dir: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    let asset = info.asset.as_ref().ok_or_else(|| "Release 缺少更新包".to_owned())?;
    let expected = asset
        .sha256
        .as_deref()
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "更新包没有 sha256 摘要，已拒绝自动更新".to_owned())?;

    let stage_dir = install_dir.join(UPDATE_DIR);
    fs::create_dir_all(&stage_dir).map_err(|error| format!("创建暂存目录失败: {error}"))?;
    for name in ["download.zip", EXE_NAME] {
        let _ = fs::remove_file(stage_dir.join(name));
    }

    let zip_path = stage_dir.join("download.zip");
    let mut download_headers = headers("application/octet-stream");
    download_headers.insert("Accept-Encoding".into(), "identity".into());
    let mut file = fs::File::create(&zip_path)
        .map_err(|error| format!("创建更新包文件失败: {error}"))?;
    let verified = (|| -> Result<(), String> {
        let mut sink = HashingFile {
            file: &mut file,
            hasher: Sha256::new(),
            written: 0,
        };
        http.stream_from_with_progress(
            &asset.url,
            &download_headers,
            0,
            &mut sink,
            progress,
        )
        .map_err(|error| format!("下载更新失败: {error}"))?;
        let actual = hex_lower(&sink.hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "更新包校验失败：期望 {}，实际 {}",
                &expected[..12],
                &actual[..12]
            ));
        }
        Ok(())
    })();
    drop(file);
    if let Err(error) = verified {
        let _ = fs::remove_file(&zip_path);
        return Err(error);
    }

    let exe_path = stage_dir.join(EXE_NAME);
    extract_release_exe(&zip_path, &exe_path)?;
    Ok(exe_path)
}

/// 边写盘边计 sha256，并拒绝超过上限的更新包。
struct HashingFile<'a> {
    file: &'a mut fs::File,
    hasher: Sha256,
    written: usize,
}

impl Write for HashingFile<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written + buf.len() > MAX_ZIP_BYTES {
            return Err(std::io::Error::other("更新包过大，已拒绝"));
        }
        self.hasher.update(buf);
        self.file.write_all(buf)?;
        self.written += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .map(|part| u16::from_le_bytes([part[0], part[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes.get(offset..offset + 4).map(|part| {
        u32::from_le_bytes([part[0], part[1], part[2], part[3]])
    })
}

fn extract_exe_from_zip(zip: &[u8]) -> Result<Vec<u8>, String> {
    if zip.len() < 22 {
        return Err("更新包格式无效".to_owned());
    }
    let search_start = zip.len().saturating_sub(22 + usize::from(u16::MAX));
    let eocd = (search_start..=zip.len() - 22)
        .rev()
        .find(|&pos| zip.get(pos..pos + 4) == Some(b"PK\x05\x06"))
        .ok_or_else(|| "更新包缺少 ZIP 目录".to_owned())?;
    if read_u16(zip, eocd + 4) != Some(0) || read_u16(zip, eocd + 6) != Some(0) {
        return Err("不支持分卷 ZIP 更新包".to_owned());
    }
    let entries = usize::from(read_u16(zip, eocd + 10).ok_or("更新包目录损坏")?);
    let cd_offset = read_u32(zip, eocd + 16).ok_or("更新包目录损坏")? as usize;

    let mut cursor = cd_offset;
    for _ in 0..entries {
        if read_u32(zip, cursor) != Some(0x0201_4b50) {
            return Err("更新包目录条目损坏".to_owned());
        }
        let method = read_u16(zip, cursor + 10).ok_or("更新包目录条目损坏")?;
        let compressed_size = read_u32(zip, cursor + 20).ok_or("更新包目录条目损坏")? as usize;
        let uncompressed_size = read_u32(zip, cursor + 24).ok_or("更新包目录条目损坏")? as usize;
        let name_len = usize::from(read_u16(zip, cursor + 28).ok_or("更新包目录条目损坏")?);
        let extra_len = usize::from(read_u16(zip, cursor + 30).ok_or("更新包目录条目损坏")?);
        let comment_len = usize::from(read_u16(zip, cursor + 32).ok_or("更新包目录条目损坏")?);
        let local_offset = read_u32(zip, cursor + 42).ok_or("更新包目录条目损坏")? as usize;
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let raw_name = zip.get(name_start..name_end).ok_or("更新包目录条目损坏")?;
        let name = String::from_utf8_lossy(raw_name);
        let base = name.rsplit(['/', '\\']).next().unwrap_or("");

        if base.eq_ignore_ascii_case(EXE_NAME) {
            if uncompressed_size as u64 > MAX_EXE_BYTES {
                return Err("更新程序过大，已拒绝".to_owned());
            }
            if read_u32(zip, local_offset) != Some(0x0403_4b50) {
                return Err("更新包本地文件头损坏".to_owned());
            }
            let local_name_len =
                usize::from(read_u16(zip, local_offset + 26).ok_or("更新包本地文件头损坏")?);
            let local_extra_len =
                usize::from(read_u16(zip, local_offset + 28).ok_or("更新包本地文件头损坏")?);
            let data_start = local_offset + 30 + local_name_len + local_extra_len;
            let data_end = data_start
                .checked_add(compressed_size)
                .ok_or("更新包条目过大")?;
            let compressed = zip
                .get(data_start..data_end)
                .ok_or_else(|| "更新包条目越界".to_owned())?;
            let mut bytes = Vec::new();
            match method {
                0 => bytes.extend_from_slice(compressed),
                8 => {
                    let mut decoder = flate2::read::DeflateDecoder::new(compressed);
                    decoder
                        .by_ref()
                        .take(MAX_EXE_BYTES + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|error| format!("解压更新程序失败: {error}"))?;
                }
                other => return Err(format!("不支持的 ZIP 压缩方式: {other}")),
            }
            if bytes.len() as u64 > MAX_EXE_BYTES {
                return Err("更新程序过大，已拒绝".to_owned());
            }
            return Ok(bytes);
        }

        cursor = name_end
            .checked_add(extra_len)
            .and_then(|end| end.checked_add(comment_len))
            .ok_or("更新包目录条目损坏")?;
    }
    Err(format!("更新包中没有 {EXE_NAME}"))
}

fn extract_release_exe(zip_path: &Path, out_path: &Path) -> Result<(), String> {
    let zip = fs::read(zip_path).map_err(|error| format!("打开更新包失败: {error}"))?;
    let bytes = extract_exe_from_zip(&zip)?;
    if !looks_like_pe(&bytes) {
        return Err(format!("更新包中的 {EXE_NAME} 不是有效的 Windows 可执行文件"));
    }
    fs::write(out_path, bytes).map_err(|error| format!("写入暂存程序失败: {error}"))?;
    Ok(())
}

fn looks_like_pe(bytes: &[u8]) -> bool {
    if bytes.len() < 64 || bytes[0] != b'M' || bytes[1] != b'Z' {
        return false;
    }
    let offset = u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
    offset
        .checked_add(4)
        .is_some_and(|end| end <= bytes.len() && &bytes[offset..end] == b"PE\0\0")
}

fn old_exe_path(running: &Path) -> PathBuf {
    let mut name = running.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    running.with_file_name(name)
}

fn update_dir_for(running: &Path) -> Option<PathBuf> {
    running.parent().map(|parent| parent.join(UPDATE_DIR))
}

/// 把运行中的 exe 改名成 `.old`，写入新 exe；失败时立即恢复旧 exe。
pub fn swap_running_exe(staged: &Path, running: &Path) -> Result<PathBuf, String> {
    let staged_bytes =
        fs::read(staged).map_err(|error| format!("读取暂存程序失败: {error}"))?;
    if !looks_like_pe(&staged_bytes) {
        return Err("暂存程序不是有效的 Windows 可执行文件".to_owned());
    }
    let old = old_exe_path(running);
    if old.exists() {
        let _ = fs::remove_file(&old);
    }
    fs::rename(running, &old).map_err(|error| format!("无法暂存当前程序: {error}"))?;
    if let Err(error) = fs::write(running, &staged_bytes) {
        let _ = fs::remove_file(running);
        let _ = fs::rename(&old, running);
        return Err(format!("替换程序失败，已恢复旧版本: {error}"));
    }
    Ok(old)
}

/// 新进程启动失败时，用 `.old` 恢复原来的 exe。
pub fn restore_old_exe(running: &Path, old: &Path) -> Result<(), String> {
    let _ = fs::remove_file(running);
    fs::rename(old, running).map_err(|error| format!("恢复旧版本失败: {error}"))
}

/// 启动替换后的程序，沿用当前参数。
pub fn launch_replacement(exe: &Path) -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    std::process::Command::new(exe)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动新版本失败: {error}"))
}

/// 启动时清理上次成功更新留下的 `.old` 与暂存目录（短暂重试等待旧进程退出）。
pub fn cleanup_after_update() {
    let Ok(running) = std::env::current_exe() else {
        return;
    };
    let old = old_exe_path(&running);
    for _ in 0..10 {
        if !old.exists() {
            break;
        }
        if fs::remove_file(&old).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if let Some(update_dir) = update_dir_for(&running) {
        for _ in 0..5 {
            if !update_dir.exists() || fs::remove_dir_all(&update_dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    fn build_zip(name: &str, data: &[u8], method: u16) -> Vec<u8> {
        let payload = if method == 8 {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        } else {
            data.to_vec()
        };
        let name = name.as_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&payload);

        let cd_offset = out.len();
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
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

    #[test]
    fn zip_extract_reads_stored_and_deflated_exe() {
        let bytes = b"MZ fake exe payload".repeat(8);
        let stored = build_zip(EXE_NAME, &bytes, 0);
        assert_eq!(extract_exe_from_zip(&stored).unwrap(), bytes);
        let deflated = build_zip(EXE_NAME, &bytes, 8);
        assert_eq!(extract_exe_from_zip(&deflated).unwrap(), bytes);
    }

    #[test]
    fn zip_extract_skips_other_entries_and_rejects_missing_exe() {
        let other = build_zip("LICENSE", b"license", 0);
        assert!(extract_exe_from_zip(&other).is_err());
    }

    #[test]
    fn version_compare_ignores_prefix_and_suffix() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.1", "v0.1.0"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.1.0-rc1", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
    }

    #[test]
    fn tag_from_redirect_location() {
        assert_eq!(
            tag_from_location("https://github.com/Lithivm/reprise/releases/tag/v0.1.0"),
            Some("v0.1.0".into())
        );
        assert_eq!(tag_from_location("https://github.com/x/y/releases"), None);
    }

    #[test]
    fn expanded_assets_html_extracts_zip_and_digest() {
        let digest = "a".repeat(64);
        let html = format!(
            r#"<a href="/Lithivm/reprise/releases/download/v0.1.0/reprise-windows-x64.zip">zip</a>
               <button clipboard-button-sha256:{digest}" aria-label="Copy to clipboard digest for reprise-windows-x64.zip"></button>"#
        );
        let assets = parse_expanded_assets(&html);
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].name, ASSET_NAME);
        assert_eq!(
            assets[0].url,
            "https://github.com/Lithivm/reprise/releases/download/v0.1.0/reprise-windows-x64.zip"
        );
        assert_eq!(assets[0].sha256.as_deref(), Some(digest.as_str()));
    }

    #[test]
    fn api_release_parses_digest_and_falls_back_url() {
        let digest = "b".repeat(64);
        let body = format!(
            r#"{{"tag_name":"v0.2.0","assets":[{{"name":"reprise-windows-x64.zip","browser_download_url":"https://example.test/a.zip","digest":"sha256:{digest}"}}]}}"#
        );
        let (tag, asset) = parse_api_release(body.as_bytes()).unwrap();
        assert_eq!(tag, "v0.2.0");
        let asset = asset.unwrap();
        assert_eq!(asset.url, "https://example.test/a.zip");
        assert_eq!(asset.sha256.as_deref(), Some(digest.as_str()));
    }

    #[test]
    fn pe_header_check_rejects_non_executable() {
        assert!(!looks_like_pe(b"MZ"));
        let mut bytes = vec![0u8; 128];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        bytes[0x3c] = 64;
        bytes[64..68].copy_from_slice(b"PE\0\0");
        assert!(looks_like_pe(&bytes));
    }

    struct FakeStream {
        body: Vec<u8>,
    }

    impl HttpStream for FakeStream {
        fn stream_from(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            _start: u64,
            writer: &mut dyn Write,
        ) -> Result<u64, reprise_net::http::HttpError> {
            writer
                .write_all(&self.body)
                .map_err(|error| reprise_net::http::HttpError::new(error.to_string()))?;
            Ok(self.body.len() as u64)
        }

        fn stream_from_with_progress(
            &self,
            _url: &str,
            _headers: &BTreeMap<String, String>,
            start: u64,
            writer: &mut dyn Write,
            progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> Result<u64, reprise_net::http::HttpError> {
            let mut written = 0u64;
            for chunk in self.body.chunks(256) {
                writer
                    .write_all(chunk)
                    .map_err(|error| reprise_net::http::HttpError::new(error.to_string()))?;
                written += chunk.len() as u64;
                progress(start + written, Some(self.body.len() as u64));
            }
            Ok(written)
        }
    }

    fn fake_exe() -> Vec<u8> {
        let mut bytes = vec![0x90u8; 256];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        bytes[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes
    }

    fn update_info_for_zip(zip: &[u8]) -> UpdateInfo {
        UpdateInfo {
            current: "0.1.0".into(),
            latest: "0.2.0".into(),
            has_new: true,
            tag: "v0.2.0".into(),
            release_url: String::new(),
            asset: Some(ReleaseAsset {
                name: ASSET_NAME.into(),
                url: "https://example.test/a.zip".into(),
                sha256: Some(hex_lower(&Sha256::digest(zip))),
            }),
        }
    }

    fn temp_install_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("reprise-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn download_streams_reports_progress_and_verifies_sha256() {
        let exe = fake_exe();
        let zip = build_zip(EXE_NAME, &exe, 0);
        let dir = temp_install_dir("ok");
        let mut seen: Vec<(u64, Option<u64>)> = Vec::new();
        let staged = download_and_stage(
            &FakeStream { body: zip.clone() },
            &update_info_for_zip(&zip),
            &dir,
            &mut |done, total| seen.push((done, total)),
        )
        .unwrap();
        assert_eq!(fs::read(&staged).unwrap(), exe);
        assert!(seen.len() > 1, "应按块回调进度");
        assert_eq!(
            seen.last().copied(),
            Some((zip.len() as u64, Some(zip.len() as u64)))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_rejects_digest_mismatch_and_removes_partial_zip() {
        let exe = fake_exe();
        let zip = build_zip(EXE_NAME, &exe, 0);
        let dir = temp_install_dir("bad");
        let mut info = update_info_for_zip(&zip);
        info.asset.as_mut().unwrap().sha256 = Some("0".repeat(64));
        let error = download_and_stage(
            &FakeStream { body: zip.clone() },
            &info,
            &dir,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert!(error.contains("校验失败"), "{error}");
        assert!(!dir.join(UPDATE_DIR).join("download.zip").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
