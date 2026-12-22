//! 元数据编辑与写回（L2）：内嵌标签写回、原子替换、失败保留原文件。
//!
//! 单曲编辑写全部字段；专辑编辑只覆盖全专辑共享字段（专辑名/专辑艺人/年份/流派），
//! 保留各曲自身的标题/艺人/碟号/曲序。

use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey, Tag};
use reprise_net::error::{Error, Result};

/// 可编辑的曲目元数据字段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditableTags {
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub year: Option<i32>,
    pub genre: String,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
}

/// 专辑层共享字段（覆盖下属单曲）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlbumTags {
    pub album: String,
    pub album_artist: String,
    pub year: Option<i32>,
    pub genre: String,
}

fn set_text(tag: &mut Tag, key: ItemKey, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        tag.remove_key(key);
    } else {
        tag.insert_text(key, value.to_owned());
    }
}

fn set_year(tag: &mut Tag, year: Option<i32>) {
    let Some(year) = year else {
        tag.remove_key(ItemKey::RecordingDate);
        tag.remove_key(ItemKey::Year);
        return;
    };
    let existing = tag
        .get_string(ItemKey::RecordingDate)
        .or_else(|| tag.get_string(ItemKey::Year))
        .map(str::to_owned);
    let rendered = match existing {
        Some(old)
            if old.len() > 4
                && old.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && old.as_bytes()[4..].starts_with(b"-") =>
        {
            format!("{year}{}", &old[4..])
        }
        _ => year.to_string(),
    };
    tag.insert_text(ItemKey::RecordingDate, rendered);
    tag.remove_key(ItemKey::Year);
}

fn apply_to_tag(tag: &mut Tag, tags: &EditableTags) {
    set_text(tag, ItemKey::TrackTitle, &tags.title);
    set_text(tag, ItemKey::TrackArtist, &tags.artist);
    set_text(tag, ItemKey::AlbumArtist, &tags.album_artist);
    set_text(tag, ItemKey::AlbumTitle, &tags.album);
    set_text(tag, ItemKey::Genre, &tags.genre);
    set_year(tag, tags.year);
    match tags.track_no {
        Some(n) => tag.set_track(n),
        None => tag.remove_track(),
    }
    match tags.disc_no {
        Some(n) => tag.set_disk(n),
        None => tag.remove_disk(),
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "track".to_owned());
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!(".{stem}.reprise-edit{ext}"))
}

/// 原子写回：复制到同目录临时副本 → 在副本上写标签 → rename 覆盖原文件；
/// 任一步失败清理临时文件，原文件保持不变。
fn write_tags_atomic(path: &Path, tags: &EditableTags) -> Result<()> {
    let tmp = temp_path(path);
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(path, &tmp)
        .map_err(|e| Error::new(format!("copy for edit {}: {e}", path.display())))?;
    let result = (|| -> Result<()> {
        let mut tagged = lofty::read_from_path(&tmp)
            .map_err(|e| Error::new(format!("read tags {}: {e}", path.display())))?;
        if tagged.primary_tag().is_none() {
            let tag_type = tagged.file_type().primary_tag_type();
            tagged.insert_tag(Tag::new(tag_type));
        }
        let tag = tagged
            .primary_tag_mut()
            .ok_or_else(|| Error::new(format!("no writable tag type for {}", path.display())))?;
        apply_to_tag(tag, tags);
        tagged
            .save_to_path(&tmp, Default::default())
            .map_err(|e| Error::new(format!("save tags {}: {e}", path.display())))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::new(format!("replace {}: {error}", path.display())));
    }
    Ok(())
}

/// 读取曲目当前可编辑字段。
pub fn read_editable(path: &Path) -> Result<EditableTags> {
    let meta = super::metadata::read_meta(path)?;
    Ok(EditableTags {
        title: meta.title,
        artist: meta.artist,
        album_artist: meta.album_artist,
        album: meta.album,
        year: meta.year,
        genre: meta.genre,
        track_no: meta.track_no,
        disc_no: meta.disc_no,
    })
}

/// 写回单曲全部可编辑字段。
pub fn write_track_tags(path: &Path, tags: &EditableTags) -> Result<()> {
    write_tags_atomic(path, tags)
}

/// 专辑层编辑：对每个文件只覆盖专辑共享字段，返回失败列表 `(path, error)`。
pub fn write_album_tags(paths: &[String], album: &AlbumTags) -> Vec<(String, String)> {
    let mut failures = Vec::new();
    for path in paths {
        let p = Path::new(path);
        let result = (|| -> Result<()> {
            let mut tags = read_editable(p)?;
            tags.album = album.album.clone();
            tags.album_artist = album.album_artist.clone();
            tags.year = album.year;
            tags.genre = album.genre.clone();
            write_tags_atomic(p, &tags)
        })();
        if let Err(error) = result {
            failures.push((path.clone(), error.to_string()));
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path) {
        let sample_rate: u32 = 8_000;
        let data_len: u32 = 800;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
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
    fn write_and_read_tags_round_trip() {
        let dir = std::env::temp_dir().join(format!("reprise-library-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.wav");
        write_wav(&path);
        let original_bytes = std::fs::read(&path).unwrap();

        let tags = EditableTags {
            title: "Planet Telex 2".into(),
            artist: "Radiohead".into(),
            album_artist: "Radiohead".into(),
            album: "The Bends".into(),
            year: Some(1995),
            genre: "Alternative".into(),
            track_no: Some(7),
            disc_no: Some(1),
        };
        write_track_tags(&path, &tags).unwrap();
        // 无临时文件残留，原文件内容已变。
        assert!(!dir.join(".sample.reprise-edit.wav").exists());
        assert_ne!(std::fs::read(&path).unwrap(), original_bytes);

        let read = read_editable(&path).unwrap();
        assert_eq!(read, tags);

        // 专辑层编辑：只覆盖共享字段。
        let failures = write_album_tags(
            &[path.to_string_lossy().into_owned()],
            &AlbumTags {
                album: "The Bends (Deluxe)".into(),
                album_artist: "Radiohead".into(),
                year: Some(1996),
                genre: "Rock".into(),
            },
        );
        assert!(failures.is_empty());
        let read = read_editable(&path).unwrap();
        assert_eq!(read.album, "The Bends (Deluxe)");
        assert_eq!(read.title, "Planet Telex 2");
        assert_eq!(read.track_no, Some(7));
        assert_eq!(read.year, Some(1996));
        assert_eq!(read.genre, "Rock");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_missing_file_fails_without_residue() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-edit-missing-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nope.wav");
        assert!(write_track_tags(&path, &EditableTags::default()).is_err());
        assert!(!dir.join(".nope.reprise-edit.wav").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
