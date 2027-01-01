//! 元数据编辑与写回（L2）：内嵌标签写回、原子替换、失败保留原文件。
//!
//! 仅做单曲编辑（写全部可编辑字段）。

use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey, Tag, TagType};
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

/// 单字段批量编辑动作：不改 / 设为某值 / 清空。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FieldPatch<T> {
    #[default]
    Keep,
    Set(T),
    Clear,
}

/// 部分字段修订：只改非 `Keep` 的字段，其余标签保持原值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TagPatch {
    pub title: FieldPatch<String>,
    pub artist: FieldPatch<String>,
    pub album_artist: FieldPatch<String>,
    pub album: FieldPatch<String>,
    pub year: FieldPatch<i32>,
    pub genre: FieldPatch<String>,
    pub track_no: FieldPatch<u32>,
    pub disc_no: FieldPatch<u32>,
}

impl TagPatch {
    pub fn is_empty(&self) -> bool {
        self.title == FieldPatch::Keep
            && self.artist == FieldPatch::Keep
            && self.album_artist == FieldPatch::Keep
            && self.album == FieldPatch::Keep
            && self.year == FieldPatch::Keep
            && self.genre == FieldPatch::Keep
            && self.track_no == FieldPatch::Keep
            && self.disc_no == FieldPatch::Keep
    }
}

fn apply_text_patch(tag: &mut Tag, key: ItemKey, patch: &FieldPatch<String>) {
    match patch {
        FieldPatch::Keep => {}
        FieldPatch::Set(value) => set_text(tag, key, value),
        FieldPatch::Clear => tag.remove_key(key),
    }
}

fn apply_to_tag_patch(tag: &mut Tag, patch: &TagPatch) {
    apply_text_patch(tag, ItemKey::TrackTitle, &patch.title);
    apply_text_patch(tag, ItemKey::TrackArtist, &patch.artist);
    apply_text_patch(tag, ItemKey::AlbumArtist, &patch.album_artist);
    apply_text_patch(tag, ItemKey::AlbumTitle, &patch.album);
    apply_text_patch(tag, ItemKey::Genre, &patch.genre);
    match &patch.year {
        FieldPatch::Keep => {}
        FieldPatch::Set(year) => set_year(tag, Some(*year)),
        FieldPatch::Clear => set_year(tag, None),
    }
    match &patch.track_no {
        FieldPatch::Keep => {}
        FieldPatch::Set(n) => tag.set_track(*n),
        FieldPatch::Clear => tag.remove_track(),
    }
    match &patch.disc_no {
        FieldPatch::Keep => {}
        FieldPatch::Set(n) => tag.set_disk(*n),
        FieldPatch::Clear => tag.remove_disk(),
    }
}

/// 批量编辑进度（与扫描进度同风格，回调给 GUI）。
#[derive(Debug, Clone, Default)]
pub struct BatchEditProgress {
    pub total: usize,
    pub processed: usize,
    pub current_path: String,
}

pub struct BatchEditOptions<'a> {
    pub cancel: Option<&'a std::sync::atomic::AtomicBool>,
    pub progress: Option<&'a dyn Fn(&BatchEditProgress)>,
}

impl Default for BatchEditOptions<'_> {
    fn default() -> Self {
        Self {
            cancel: None,
            progress: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchEditReport {
    pub updated: usize,
    pub failures: Vec<(String, String)>,
    pub cancelled: bool,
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

/// 原子写回：复制到同目录临时副本 → 在副本上改标签 → rename 覆盖原文件；
/// 任一步失败清理临时文件，原文件保持不变。
fn edit_file_atomic(path: &Path, apply: impl FnOnce(&mut Tag) -> Result<()>) -> Result<()> {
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
        apply(tag)?;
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

fn write_tags_atomic(path: &Path, tags: &EditableTags) -> Result<()> {
    edit_file_atomic(path, |tag| {
        apply_to_tag(tag, tags);
        Ok(())
    })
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

/// 按部分字段修订写回单曲（只动被启用的字段）。
pub fn write_track_patch(path: &Path, patch: &TagPatch) -> Result<()> {
    if patch.is_empty() {
        return Ok(());
    }
    edit_file_atomic(path, |tag| {
        apply_to_tag_patch(tag, patch);
        Ok(())
    })
}

/// 批量按部分字段修订写回多首曲目：逐文件原子替换、失败隔离、可取消。
pub fn edit_tracks(
    paths: &[String],
    patch: &TagPatch,
    options: &BatchEditOptions<'_>,
) -> BatchEditReport {
    let mut report = BatchEditReport::default();
    let total = paths.len();
    if patch.is_empty() {
        return report;
    }
    for (index, path) in paths.iter().enumerate() {
        if options
            .cancel
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
        {
            report.cancelled = true;
            break;
        }
        match write_track_patch(Path::new(path), patch) {
            Ok(()) => report.updated += 1,
            Err(error) => {
                reprise_net::log::get_logger("library").warning(&format!(
                    "元数据写回失败: {path}: {error}"
                ));
                report.failures.push((path.clone(), error.to_string()));
            }
        }
        if let Some(callback) = options.progress {
            callback(&BatchEditProgress {
                total,
                processed: index + 1,
                current_path: path.clone(),
            });
        }
    }
    report
}

/// 写回 ReplayGain 四件套标签（保留其它标签/封面不变）。
pub struct ReplayGainTags {
    pub track_gain_db: f64,
    pub track_peak: f64,
    pub album_gain_db: Option<f64>,
    pub album_peak: Option<f64>,
    /// 相对 -23 LUFS 的增益（dB）；仅 VorbisComments 容器（FLAC/Ogg/Opus）写入。
    pub r128_track_gain_db: Option<f64>,
    pub r128_album_gain_db: Option<f64>,
}

/// dB → R128 Q7.8 定点整数（1/256 dB）。
pub fn r128_q7_8(gain_db: f64) -> i64 {
    (gain_db * 256.0).round() as i64
}

pub fn write_replaygain_tags(path: &Path, tags: &ReplayGainTags) -> Result<()> {
    edit_file_atomic(path, |tag| {
        tag.insert_text(
            ItemKey::ReplayGainTrackGain,
            format!("{:+.2} dB", tags.track_gain_db),
        );
        tag.insert_text(
            ItemKey::ReplayGainTrackPeak,
            format!("{:.6}", tags.track_peak),
        );
        match tags.album_gain_db {
            Some(gain) => {
                tag.insert_text(ItemKey::ReplayGainAlbumGain, format!("{gain:+.2} dB"));
            }
            None => tag.remove_key(ItemKey::ReplayGainAlbumGain),
        }
        match tags.album_peak {
            Some(peak) => {
                tag.insert_text(ItemKey::ReplayGainAlbumPeak, format!("{peak:.6}"));
            }
            None => tag.remove_key(ItemKey::ReplayGainAlbumPeak),
        }
        // R128 标签只对 VorbisComments（FLAC/Ogg/Opus）有意义；lofty 也只在该
        // tag 类型映射了 ItemKey::R128TrackGain/R128AlbumGain。
        if tag.tag_type() == TagType::VorbisComments {
            match tags.r128_track_gain_db {
                Some(gain) => {
                    tag.insert_text(ItemKey::R128TrackGain, r128_q7_8(gain).to_string());
                }
                None => tag.remove_key(ItemKey::R128TrackGain),
            }
            match tags.r128_album_gain_db {
                Some(gain) => {
                    tag.insert_text(ItemKey::R128AlbumGain, r128_q7_8(gain).to_string());
                }
                None => tag.remove_key(ItemKey::R128AlbumGain),
            }
        }
        Ok(())
    })
}

fn picture_mime(ext: &str) -> lofty::picture::MimeType {
    use lofty::picture::MimeType;
    match ext {
        "png" => MimeType::Png,
        "webp" => MimeType::Unknown("image/webp".to_owned()),
        "bmp" => MimeType::Bmp,
        "gif" => MimeType::Gif,
        _ => MimeType::Jpeg,
    }
}

fn validate_cover(image: &[u8]) -> Result<&'static str> {
    super::cover::image_extension(image)
        .ok_or_else(|| Error::new("unsupported cover image format (jpg/png/webp/bmp/gif)"))
}

/// 把内嵌封面替换为新图（清空旧图片后写入 FrontCover）；单曲级。
pub fn write_track_cover(path: &Path, image: &[u8]) -> Result<()> {
    use lofty::picture::{Picture, PictureType};
    let ext = validate_cover(image)?;
    let picture = Picture::unchecked(image.to_vec())
        .pic_type(PictureType::CoverFront)
        .mime_type(picture_mime(ext))
        .build();
    edit_file_atomic(path, |tag| {
        while !tag.pictures().is_empty() {
            tag.remove_picture(0);
        }
        tag.push_picture(picture);
        Ok(())
    })
}

/// 专辑级封面：覆盖全部目标音频的内嵌封面；目录若原本有外置封面，也替换为新图。
/// 返回失败列表 `(path, error)`。
pub fn write_album_cover(paths: &[String], image: &[u8]) -> Result<Vec<(String, String)>> {
    validate_cover(image)?;
    let mut failures = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in paths {
        let p = Path::new(path);
        if let Err(error) = write_track_cover(p, image) {
            reprise_net::log::get_logger("library").warning(&format!(
                "封面写回失败: {path}: {error}"
            ));
            failures.push((path.clone(), error.to_string()));
        }
        if let Some(dir) = p.parent() {
            if !dirs.iter().any(|d| d == dir) {
                dirs.push(dir.to_path_buf());
            }
        }
    }
    for dir in dirs {
        if let Err(error) = super::cover::replace_external_cover(&dir, image) {
            reprise_net::log::get_logger("library").warning(&format!(
                "外置封面替换失败: {}: {error}",
                dir.display()
            ));
            failures.push((dir.to_string_lossy().into_owned(), error.to_string()));
        }
    }
    Ok(failures)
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

        // 再次编辑清空可选字段。
        let cleared = EditableTags {
            title: "Still Here".into(),
            artist: String::new(),
            album_artist: String::new(),
            album: "The Bends".into(),
            year: None,
            genre: String::new(),
            track_no: None,
            disc_no: None,
        };
        write_track_tags(&path, &cleared).unwrap();
        let read = read_editable(&path).unwrap();
        assert_eq!(read, cleared);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cover_edit_rewrites_embedded_and_external_cover() {
        use lofty::file::TaggedFileExt;
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-cover-edit-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("01.wav");
        write_wav(&path);
        let old_cover = dir.join("cover.jpg");
        std::fs::write(&old_cover, [0xFF, 0xD8, 0xFF, 0x00]).unwrap();

        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
        let paths = vec![path.to_string_lossy().into_owned()];
        let failures = write_album_cover(&paths, &png).unwrap();
        assert!(failures.is_empty(), "{failures:?}");

        // 外置封面被替换为 cover.png，旧 cover.jpg 已删除。
        assert!(!old_cover.exists());
        assert_eq!(std::fs::read(dir.join("cover.png")).unwrap(), png);
        // 内嵌封面已写入。
        let tagged = lofty::read_from_path(&path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.pictures().len(), 1);
        assert_eq!(tag.pictures()[0].data(), png);

        // 单曲级更换只改指定文件内嵌图。
        let jpg = [0xFFu8, 0xD8, 0xFF, 9, 9];
        write_track_cover(&path, &jpg).unwrap();
        let tagged = lofty::read_from_path(&path).unwrap();
        assert_eq!(tagged.primary_tag().unwrap().pictures()[0].data(), jpg);

        // 非图片字节报错且原文件不变。
        assert!(write_track_cover(&path, b"not an image").is_err());
        let tagged = lofty::read_from_path(&path).unwrap();
        assert_eq!(tagged.primary_tag().unwrap().pictures()[0].data(), jpg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replaygain_tags_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-rg-tags-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("track.wav");
        write_wav(&path);
        let tags = ReplayGainTags {
            track_gain_db: -7.25,
            track_peak: 0.987654,
            album_gain_db: Some(-7.76),
            album_peak: Some(1.000000),
            r128_track_gain_db: Some(-12.75),
            r128_album_gain_db: Some(-13.26),
        };
        write_replaygain_tags(&path, &tags).unwrap();
        let tagged = lofty::read_from_path(&path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(
            tag.get_string(ItemKey::ReplayGainTrackGain),
            Some("-7.25 dB")
        );
        assert_eq!(
            tag.get_string(ItemKey::ReplayGainTrackPeak),
            Some("0.987654")
        );
        assert_eq!(
            tag.get_string(ItemKey::ReplayGainAlbumGain),
            Some("-7.76 dB")
        );
        assert_eq!(tag.get_string(ItemKey::ReplayGainAlbumPeak), Some("1.000000"));
        // WAV 不是 VorbisComments，R128 标签不会写入。
        assert_eq!(tag.get_string(ItemKey::R128TrackGain), None);
        assert_eq!(r128_q7_8(-2.0), -512);
        assert_eq!(r128_q7_8(1.5), 384);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tag_patch_only_touches_selected_fields() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-edit-patch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("01.wav");
        write_wav(&path);
        let base = EditableTags {
            title: "Song".into(),
            artist: "Artist".into(),
            album_artist: "Old AA".into(),
            album: "Old Album".into(),
            year: Some(2001),
            genre: "Rock".into(),
            track_no: Some(3),
            disc_no: Some(1),
        };
        write_track_tags(&path, &base).unwrap();

        let patch = TagPatch {
            album: FieldPatch::Set("Merge Album".into()),
            album_artist: FieldPatch::Set("Various Artists".into()),
            genre: FieldPatch::Clear,
            ..TagPatch::default()
        };
        assert!(!patch.is_empty());
        write_track_patch(&path, &patch).unwrap();
        let read = read_editable(&path).unwrap();
        assert_eq!(read.title, "Song");
        assert_eq!(read.artist, "Artist");
        assert_eq!(read.year, Some(2001));
        assert_eq!(read.track_no, Some(3));
        assert_eq!(read.disc_no, Some(1));
        assert_eq!(read.album, "Merge Album");
        assert_eq!(read.album_artist, "Various Artists");
        assert_eq!(read.genre, "");
        assert!(TagPatch::default().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_tracks_isolates_failures_and_honors_cancel() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-edit-batch-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_wav(&a);
        write_wav(&b);
        let a_str = a.to_string_lossy().into_owned();
        let b_str = b.to_string_lossy().into_owned();
        let missing = dir.join("missing.wav").to_string_lossy().into_owned();
        let patch = TagPatch {
            album: FieldPatch::Set("Mix".into()),
            ..TagPatch::default()
        };
        let calls = std::cell::RefCell::new(Vec::new());
        let progress = |p: &BatchEditProgress| calls.borrow_mut().push((p.processed, p.total));
        let report = edit_tracks(
            &[a_str.clone(), b_str.clone(), missing],
            &patch,
            &BatchEditOptions {
                cancel: None,
                progress: Some(&progress),
            },
        );
        assert_eq!(report.updated, 2);
        assert_eq!(report.failures.len(), 1);
        assert!(!report.cancelled);
        assert_eq!(*calls.borrow(), vec![(1, 3), (2, 3), (3, 3)]);
        assert_eq!(read_editable(&a).unwrap().album, "Mix");
        assert_eq!(read_editable(&b).unwrap().album, "Mix");

        // 取消：一首都不写。
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let patch2 = TagPatch {
            album: FieldPatch::Set("Never".into()),
            ..TagPatch::default()
        };
        let report = edit_tracks(
            &[a_str, b_str],
            &patch2,
            &BatchEditOptions {
                cancel: Some(&cancel),
                progress: None,
            },
        );
        assert!(report.cancelled);
        assert_eq!(report.updated, 0);
        assert_eq!(read_editable(&a).unwrap().album, "Mix");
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
