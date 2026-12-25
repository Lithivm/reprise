//! 音频元数据读取（lofty）与专辑归并键解析。
//!
//! 专辑键回退顺序：MusicBrainz Release(Album) ID > ReleaseGroup ID >
//! 规范化(albumartist 或 artist) + 规范化(album) > 非根目录父目录名 > 未知专辑。
//! 排序键与身份键分开保存，排序键统一为 trim + 小写 + 压缩空白（不引入拼音依赖）。
//!
//! 注：暂定设计里的「显式分组键（自定义标签）」暂未启用——lofty 0.26 的 `Tag`
//! 不暴露未映射的自由格式标签，后续如需可从原始标签读取。

use std::fs::File;
use std::path::Path;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey};
use reprise_net::error::{Error, Result};

/// 首版支持的音频扩展名（小写）。
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "mp4", "aac", "wav", "dsf", "dff",
];

pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            let ext = ext.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.iter().any(|allowed| *allowed == ext)
        })
}

pub fn format_of(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

/// 从文件标签读出的元数据（不含外置封面/歌词等文件系统信息）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackMeta {
    pub format: String,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub disc_no: Option<u32>,
    pub track_no: Option<u32>,
    pub year: Option<i32>,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub bitrate: Option<u32>,
    pub has_embedded_cover: bool,
    pub mb_release_id: Option<String>,
    pub mb_release_group_id: Option<String>,
}

fn trimmed(value: Option<&str>) -> String {
    value.map(|s| s.trim().to_owned()).unwrap_or_default()
}

fn non_empty(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// 读取标签与音频属性；损坏/非音频文件返回错误（由扫描器隔离跳过）。
pub fn read_meta(path: &Path) -> Result<TrackMeta> {
    let mut meta = TrackMeta {
        format: format_of(path),
        ..TrackMeta::default()
    };
    // DSDIFF（DFF）由容器层解析属性与内嵌 ID3；DSF 由 lofty 原生支持。
    if meta.format == "dff" {
        let file = File::open(path)
            .map_err(|e| Error::new(format!("open {}: {e}", path.display())))?;
        let stream = crate::dsd::DsdStream::open(file)
            .map_err(|e| Error::new(format!("read dsd {}: {e}", path.display())))?;
        let info = stream.info();
        meta.duration_ms = Some(info.duration_ms());
        meta.sample_rate = Some(info.sample_rate);
        meta.bits_per_sample = Some(1);
        meta.bitrate = Some(info.sample_rate * u32::from(info.channels) / 1000);
        if let Some(bytes) = stream.metadata() {
            let tags = crate::dsd::parse_id3v2(bytes);
            meta.title = tags.title;
            meta.artist = tags.artist;
            meta.album_artist = tags.album_artist;
            meta.album = tags.album;
            meta.genre = tags.genre;
            meta.track_no = tags.track_no;
            meta.disc_no = tags.disc_no;
            meta.year = tags.year;
            meta.has_embedded_cover = tags.has_embedded_cover;
            meta.mb_release_id = tags.mb_release_id;
            meta.mb_release_group_id = tags.mb_release_group_id;
        }
        return Ok(meta);
    }
    let tagged = lofty::read_from_path(path)
        .map_err(|e| Error::new(format!("read tags {}: {e}", path.display())))?;
    let props = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());

    meta.duration_ms = Some(props.duration().as_millis() as i64);
    meta.sample_rate = props.sample_rate();
    meta.bits_per_sample = props.bit_depth().map(u32::from);
    meta.bitrate = props.audio_bitrate();
    if let Some(tag) = tag {
        meta.title = trimmed(tag.get_string(ItemKey::TrackTitle));
        meta.artist = trimmed(tag.get_string(ItemKey::TrackArtist));
        meta.album = trimmed(tag.get_string(ItemKey::AlbumTitle));
        meta.album_artist = trimmed(tag.get_string(ItemKey::AlbumArtist));
        meta.genre = trimmed(tag.get_string(ItemKey::Genre));
        meta.disc_no = tag.disk();
        meta.track_no = tag.track();
        meta.year = tag.date().map(|date| i32::from(date.year));
        meta.has_embedded_cover = !tag.pictures().is_empty();
        meta.mb_release_id = non_empty(tag.get_string(ItemKey::MusicBrainzReleaseId));
        meta.mb_release_group_id =
            non_empty(tag.get_string(ItemKey::MusicBrainzReleaseGroupId));
    }
    Ok(meta)
}

/// 专辑身份与展示/排序字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumIdentity {
    pub key: String,
    pub title: String,
    pub album_artist: String,
    pub sort_title: String,
    pub sort_artist: String,
}

fn collapse_ws(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 规范化键片段：trim + Unicode 小写 + 空白折叠为单个空格。
pub fn normalize_part(value: &str) -> String {
    collapse_ws(value).to_lowercase()
}

/// 排序键：与身份键分离（后续改排序规则不影响专辑归并）。
pub fn sort_key(value: &str) -> String {
    normalize_part(value)
}

fn album_artist_of(meta: &TrackMeta) -> String {
    if !meta.album_artist.trim().is_empty() {
        meta.album_artist.trim().to_owned()
    } else {
        meta.artist.trim().to_owned()
    }
}

/// 解析曲目所属专辑（身份键 + 展示字段）。
pub fn resolve_album(meta: &TrackMeta, path: &Path, root: &Path) -> AlbumIdentity {
    let album_artist = album_artist_of(meta);
    let album = meta.album.trim();

    let (key, title) = if let Some(id) = meta.mb_release_id.as_deref() {
        (format!("mbid:{}", normalize_part(id)), album.to_owned())
    } else if let Some(id) = meta.mb_release_group_id.as_deref() {
        (format!("rg:{}", normalize_part(id)), album.to_owned())
    } else if !album.is_empty() {
        (
            format!(
                "tag:{}\u{1f}{}",
                normalize_part(&album_artist),
                normalize_part(album)
            ),
            album.to_owned(),
        )
    } else {
        // 无 album 标签：仅当文件不在根目录直属时，退回到父目录名。
        let parent = path.parent();
        let non_root_parent = parent.filter(|parent| {
            let parent_str = parent.to_string_lossy();
            !super::config::same_path(parent, root) && !parent_str.is_empty()
        });
        if let Some(parent) = non_root_parent {
            let name = parent
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !name.is_empty() {
                (
                    format!("dir:{}", normalize_part(&parent.to_string_lossy())),
                    name,
                )
            } else {
                ("unknown".to_owned(), String::new())
            }
        } else {
            ("unknown".to_owned(), String::new())
        }
    };

    let title = collapse_ws(&title);
    let album_artist = collapse_ws(&album_artist);
    AlbumIdentity {
        sort_title: sort_key(&title),
        sort_artist: sort_key(&album_artist),
        key,
        title,
        album_artist,
    }
}

/// 曲目标题兜底：无标题标签时用文件名（去扩展名）。
pub fn track_title_or_stem(meta: &TrackMeta, path: &Path) -> String {
    if !meta.title.trim().is_empty() {
        return meta.title.trim().to_owned();
    }
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 曲目展示艺术家兜底：无 artist 标签时用 album artist。
pub fn track_artist_or_album_artist(meta: &TrackMeta, album: &AlbumIdentity) -> String {
    if !meta.artist.trim().is_empty() {
        meta.artist.trim().to_owned()
    } else {
        album.album_artist.clone()
    }
}

/// 路径转字符串（写库用）。
pub fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(artist: &str, album_artist: &str, album: &str) -> TrackMeta {
        TrackMeta {
            artist: artist.into(),
            album_artist: album_artist.into(),
            album: album.into(),
            title: "Song".into(),
            ..TrackMeta::default()
        }
    }

    #[test]
    fn supported_extensions_case_insensitive() {
        assert!(is_supported_audio(Path::new("a.FLAC")));
        assert!(is_supported_audio(Path::new("a.M4a")));
        assert!(!is_supported_audio(Path::new("a.jpg")));
        assert!(!is_supported_audio(Path::new("no_ext")));
    }

    #[test]
    fn mbid_beats_release_group_and_tags() {
        let mut m = meta("Artist", "Album Artist", "Album");
        m.mb_release_group_id = Some("RG-1".into());
        m.mb_release_id = Some("MB-1".into());
        let id = resolve_album(&m, Path::new("/music/a.flac"), Path::new("/music"));
        assert_eq!(id.key, "mbid:mb-1");
        assert_eq!(id.title, "Album");
        assert_eq!(id.album_artist, "Album Artist");

        m.mb_release_id = None;
        let id = resolve_album(&m, Path::new("/music/a.flac"), Path::new("/music"));
        assert_eq!(id.key, "rg:rg-1");
    }

    #[test]
    fn tag_key_normalizes_whitespace_and_case_and_falls_back_to_artist() {
        let m = meta("Radiohead", "", "  The   Bends ");
        let id = resolve_album(&m, Path::new("/music/a.m4a"), Path::new("/music"));
        assert_eq!(id.key, "tag:radiohead\u{1f}the bends");
        assert_eq!(id.title, "The Bends");
        assert_eq!(id.album_artist, "Radiohead");
        assert_eq!(id.sort_title, "the bends");
        assert_eq!(id.sort_artist, "radiohead");
    }

    #[test]
    fn album_artist_preferred_over_track_artist() {
        let m = meta("Guest", "Radiohead", "The Bends");
        let id = resolve_album(&m, Path::new("/music/a.m4a"), Path::new("/music"));
        assert_eq!(id.album_artist, "Radiohead");
        assert_eq!(id.key, "tag:radiohead\u{1f}the bends");
    }

    #[test]
    fn flat_root_file_without_album_is_unknown() {
        let m = meta("Radiohead", "", "");
        let id = resolve_album(&m, Path::new("/music/scattered.m4a"), Path::new("/music"));
        assert_eq!(id.key, "unknown");
        assert!(id.title.is_empty());
    }

    #[test]
    fn nested_file_without_album_uses_parent_dir() {
        let m = meta("Radiohead", "", "");
        let id = resolve_album(
            &m,
            Path::new("/music/Radiohead/The Bends/01.flac"),
            Path::new("/music"),
        );
        assert!(id.key.starts_with("dir:"));
        assert_eq!(id.title, "The Bends");
        // 同一目录同专辑，不同目录分开。
        let same = resolve_album(
            &m,
            Path::new("/music/Radiohead/The Bends/02.flac"),
            Path::new("/music"),
        );
        assert_eq!(id.key, same.key);
        let other = resolve_album(
            &m,
            Path::new("/music/Radiohead/OK Computer/01.flac"),
            Path::new("/music"),
        );
        assert_ne!(id.key, other.key);
    }

    #[test]
    fn title_and_artist_fallbacks() {
        let mut m = meta("", "Radiohead", "The Bends");
        let album = resolve_album(&m, Path::new("/music/01.flac"), Path::new("/music"));
        assert_eq!(track_artist_or_album_artist(&m, &album), "Radiohead");
        m.title.clear();
        assert_eq!(
            track_title_or_stem(&m, Path::new("/music/01 Planet Telex.flac")),
            "01 Planet Telex"
        );
    }

    /// 生成一个最小合法 PCM WAV（16-bit mono 44100Hz，0.1s 静音）。
    fn write_minimal_wav(path: &Path) {
        let sample_rate: u32 = 44_100;
        let data_len: u32 = sample_rate / 10 * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn read_meta_reads_wav_properties_without_tags() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-meta-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.wav");
        write_minimal_wav(&path);
        let m = read_meta(&path).unwrap();
        assert_eq!(m.format, "wav");
        assert_eq!(m.sample_rate, Some(44_100));
        assert_eq!(m.bits_per_sample, Some(16));
        assert!(m.duration_ms.unwrap() >= 90 && m.duration_ms.unwrap() <= 110);
        assert!(!m.has_embedded_cover);
        assert!(m.title.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_meta_rejects_non_audio() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-bad-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("not-audio.wav");
        std::fs::write(&path, b"not actually wav").unwrap();
        assert!(read_meta(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
