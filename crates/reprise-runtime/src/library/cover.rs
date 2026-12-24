//! 封面与歌词侧车识别（L1）。
//!
//! - 外置封面：同目录 `cover/folder/front/album/front cover` + 常见图片扩展名，按名称优先级选取；
//! - 内嵌封面：无外置时提取原始字节到 `state/library_cache/covers/<sha256>.<ext>`（按内容去重）；
//! - 歌词：同目录同名 `.lrc`，回退 `曲名 - 艺人.lrc` / `艺人 - 曲名.lrc`。

use std::path::{Path, PathBuf};

use lofty::file::TaggedFileExt;
use lofty::picture::{MimeType, Picture, PictureType};
use reprise_net::error::{Error, Result};
use sha2::{Digest, Sha256};

/// 外置封面名称优先级（小写、不含扩展名）。
pub const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "front cover"];
/// 外置封面扩展名优先级（小写）。
pub const COVER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp"];

/// 在目录里找外置封面；同目录多个候选取优先级最高的（名称 > 扩展名）。
pub fn find_external_cover(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(usize, usize, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let Some(name_rank) = COVER_NAMES.iter().position(|n| *n == stem) else {
            continue;
        };
        let Some(ext_rank) = COVER_EXTENSIONS.iter().position(|e| *e == ext) else {
            continue;
        };
        let better = match &best {
            None => true,
            Some((best_name, best_ext, _)) => {
                (name_rank, ext_rank) < (*best_name, *best_ext)
            }
        };
        if better {
            best = Some((name_rank, ext_rank, path));
        }
    }
    best.map(|(_, _, path)| path)
}

/// 目录下所有外置封面候选文件（用于删除专辑时一并移入回收站）。
pub fn cover_candidates(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if COVER_NAMES.contains(&stem) && COVER_EXTENSIONS.contains(&ext) {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// 按文件头识别图片格式并返回扩展名（仅支持常见位图）。
pub fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.starts_with(b"BM") {
        Some("bmp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else {
        None
    }
}

/// 若目录存在外置封面，则用新图替换（删除全部旧候选文件并写入 `cover.<ext>`）；
/// 目录原本没有外置封面时不做任何事返回 `Ok(false)`。
pub fn replace_external_cover(dir: &Path, image: &[u8]) -> Result<bool> {
    if find_external_cover(dir).is_none() {
        return Ok(false);
    }
    let ext = image_extension(image)
        .ok_or_else(|| Error::new("unsupported cover image format"))?;
    for old in cover_candidates(dir) {
        std::fs::remove_file(&old)
            .map_err(|e| Error::new(format!("remove old cover {}: {e}", old.display())))?;
    }
    let target = dir.join(format!("cover.{ext}"));
    std::fs::write(&target, image)
        .map_err(|e| Error::new(format!("write cover {}: {e}", target.display())))?;
    Ok(true)
}

fn sanitize_lrc_part(value: &str) -> String {
    value
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect()
}

/// 找同目录歌词：同名优先（.ttml/.yrc 逐词优先于 .lrc/.txt），
/// 其次 `曲名 - 艺人.*`、`艺人 - 曲名.*`。
pub fn find_lyrics(audio_path: &Path, title: &str, artist: &str) -> Option<PathBuf> {
    const EXTENSIONS: [&str; 4] = ["ttml", "yrc", "lrc", "txt"];
    let dir = audio_path.parent()?;
    if let Some(stem) = audio_path.file_stem().and_then(|s| s.to_str()) {
        for extension in EXTENSIONS {
            let direct = dir.join(format!("{stem}.{extension}"));
            if direct.is_file() {
                return Some(direct);
            }
        }
    }
    let title = sanitize_lrc_part(title);
    let artist = sanitize_lrc_part(artist);
    for (first, second) in [(&title, &artist), (&artist, &title)] {
        if first.is_empty() || second.is_empty() {
            continue;
        }
        for extension in EXTENSIONS {
            let candidate = dir.join(format!("{first} - {second}.{extension}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Windows 文件系统大小写不敏感，直接命中；大小写不一致的情况由同名路径已覆盖。
    None
}

/// 歌词文件 mtime（纳秒）。
pub fn lyrics_mtime_ns(path: &Path) -> Option<i64> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let duration = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(duration.as_nanos().min(i64::MAX as u128) as i64)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn extension_for_mime(mime: Option<&MimeType>) -> &'static str {
    match mime {
        Some(MimeType::Png) => "png",
        Some(MimeType::Jpeg) => "jpg",
        Some(MimeType::Tiff) => "tiff",
        Some(MimeType::Bmp) => "bmp",
        Some(MimeType::Gif) => "gif",
        Some(MimeType::Unknown(other)) if other.to_ascii_lowercase().contains("webp") => "webp",
        _ => "jpg",
    }
}

/// 把图片字节写入封面缓存（按内容 hash 去重），返回缓存文件路径。
pub fn store_cover_bytes(data: &[u8], mime: Option<&MimeType>, covers_dir: &Path) -> Result<PathBuf> {
    if data.is_empty() {
        return Err(Error::new("empty cover image"));
    }
    let digest = Sha256::digest(data);
    let path = covers_dir.join(format!("{}.{}", hex(&digest), extension_for_mime(mime)));
    if !path.is_file() {
        std::fs::create_dir_all(covers_dir)
            .map_err(|e| Error::new(format!("create cover cache dir: {e}")))?;
        std::fs::write(&path, data)
            .map_err(|e| Error::new(format!("write cover cache {}: {e}", path.display())))?;
    }
    Ok(path)
}

fn pick_cover_picture(tagged: &lofty::file::TaggedFile) -> Option<&Picture> {
    let mut fallback: Option<&Picture> = None;
    for tag in tagged.tags() {
        for picture in tag.pictures() {
            if picture.pic_type() == PictureType::CoverFront {
                return Some(picture);
            }
            if fallback.is_none() {
                fallback = Some(picture);
            }
        }
    }
    fallback
}

/// 提取内嵌封面到缓存；无内嵌返回 `Ok(None)`。
pub fn extract_embedded_cover(audio_path: &Path, covers_dir: &Path) -> Result<Option<PathBuf>> {
    let tagged = lofty::read_from_path(audio_path)
        .map_err(|e| Error::new(format!("read embedded cover {}: {e}", audio_path.display())))?;
    let Some(picture) = pick_cover_picture(&tagged) else {
        return Ok(None);
    };
    let path = store_cover_bytes(picture.data(), picture.mime_type(), covers_dir)?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-cover-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn external_cover_priority_by_name_then_ext() {
        let dir = temp_dir("priority");
        std::fs::write(dir.join("folder.jpg"), b"1").unwrap();
        std::fs::write(dir.join("album.png"), b"2").unwrap();
        assert_eq!(find_external_cover(&dir).unwrap().file_name().unwrap(), "folder.jpg");
        std::fs::write(dir.join("COVER.JPG"), b"3").unwrap();
        assert_eq!(find_external_cover(&dir).unwrap().file_name().unwrap(), "COVER.JPG");
        std::fs::write(dir.join("cover.png"), b"4").unwrap();
        // 同名时 jpg 优先于 png。
        assert_eq!(find_external_cover(&dir).unwrap().file_name().unwrap(), "COVER.JPG");
        std::fs::remove_file(dir.join("COVER.JPG")).unwrap();
        assert_eq!(find_external_cover(&dir).unwrap().file_name().unwrap(), "cover.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_cover_none_when_no_candidates() {
        let dir = temp_dir("none");
        std::fs::write(dir.join("random.jpg"), b"x").unwrap();
        assert!(find_external_cover(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyrics_prefers_same_stem_then_title_artist() {
        let dir = temp_dir("lyrics");
        let audio = dir.join("1-01 Planet Telex.flac");
        std::fs::write(&audio, b"x").unwrap();
        assert!(find_lyrics(&audio, "Planet Telex", "Radiohead").is_none());

        let by_name = dir.join("Planet Telex - Radiohead.lrc");
        std::fs::write(&by_name, b"[00:00.00]x").unwrap();
        assert_eq!(find_lyrics(&audio, "Planet Telex", "Radiohead"), Some(by_name.clone()));
        assert!(lyrics_mtime_ns(&by_name).is_some());

        let same_stem = dir.join("1-01 Planet Telex.lrc");
        std::fs::write(&same_stem, b"[00:00.00]x").unwrap();
        assert_eq!(find_lyrics(&audio, "Planet Telex", "Radiohead"), Some(same_stem));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_cover_bytes_dedupes_by_hash_and_maps_extension() {
        let dir = temp_dir("store");
        let covers = dir.join("covers");
        let a = store_cover_bytes(b"same-bytes", Some(&MimeType::Png), &covers).unwrap();
        let b = store_cover_bytes(b"same-bytes", Some(&MimeType::Png), &covers).unwrap();
        assert_eq!(a, b);
        assert!(a.to_string_lossy().ends_with(".png"));
        assert_eq!(std::fs::read(&a).unwrap(), b"same-bytes");

        let jpeg = store_cover_bytes(b"other", None, &covers).unwrap();
        assert!(jpeg.to_string_lossy().ends_with(".jpg"));
        assert_eq!(std::fs::read_dir(&covers).unwrap().count(), 2);

        let webp = store_cover_bytes(
            b"webp",
            Some(&MimeType::Unknown("image/webp".into())),
            &covers,
        )
        .unwrap();
        assert!(webp.to_string_lossy().ends_with(".webp"));
        assert!(store_cover_bytes(b"", None, &covers).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
