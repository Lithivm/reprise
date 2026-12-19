//! 网易云文件打标（M4）：lofty 写标签 + 封面嵌入 + LRC 歌词旁路。
//!
//! 键映射沿用 [`crate::sources::qobuz`] 的做法（Vorbis 标准键 → ItemKey 变体，
//! 写入时按标签类型反查键名）；网易云无 UPC，额外把请求音质写进 COMMENT。

use std::path::Path;

use reprise_net::error::{Error, Result};

use crate::sources::netease::models::Track;

/// 一首曲目的标签集。
#[derive(Debug, Clone, Default)]
pub struct TrackTags {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    /// 发行年份（4 位）。
    pub year: Option<String>,
    /// 请求音质标签（如 `lossless` / `high`），写入 COMMENT。
    pub quality: String,
}

impl TrackTags {
    pub fn from_track(track: &Track, quality: &str) -> Self {
        let year = track
            .publish_time_ms
            .filter(|ms| *ms > 0)
            .and_then(|ms| {
                let secs = ms / 1000;
                // 公历转年份（与 qobuz 相同的手写 civil_from_days）。
                let days = secs / 86_400;
                let (y, _, _) = civil_from_days(days);
                (1970..=2100).contains(&y).then(|| y.to_string())
            });
        Self {
            title: track.name.clone(),
            artist: track.artist_names("、"),
            album: track.album.name.clone(),
            track_no: (track.track_no > 0).then_some(track.track_no),
            disc_no: track.disc.parse::<u32>().ok(),
            year,
            quality: quality.to_owned(),
        }
    }
}

/// days → (y, m, d)，Howard Hinnant civil_from_days（参考 qobuz 实现）。
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// 按扩展名推断封面 MIME（网易云封面多为 jpg/png）。
pub fn cover_mime_from_url(url: &str) -> &'static str {
    let path = url.split(['?', '!']).next().unwrap_or(url);
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/jpeg",
    }
}

/// 写标签 + 封面到 `path`；`lyrics` 非空时另写同名 `.lrc` 旁路。
pub fn tag_audio_file(
    path: &Path,
    tags: &TrackTags,
    cover: Option<&[u8]>,
    cover_mime: &str,
    lyrics: Option<&str>,
) -> Result<()> {
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::picture::PictureType;
    use lofty::tag::{ItemKey, Tag, TagType};

    if let Some(lyrics) = lyrics {
        write_lyrics_sidecar(path, lyrics)?;
    }
    if cover.is_none() && tags.quality.is_empty() && tags.title.is_empty() {
        return Ok(()); // 无事可做。
    }

    let mut tagged = lofty::read_from_path(path)
        .map_err(|e| Error::new(format!("lofty read failed ({}): {e}", path.display())))?;
    if tagged.primary_tag().is_none() {
        let tag_type = match path.extension().and_then(|e| e.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("mp3") => TagType::Id3v2,
            _ => TagType::VorbisComments,
        };
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| Error::new("no writable primary tag"))?;

    fn set(tag: &mut lofty::tag::Tag, key: &str, value: String) {
        if value.is_empty() {
            return;
        }
        if let Some(item_key) = ItemKey::from_key(TagType::VorbisComments, key) {
            tag.insert_text(item_key, value);
        }
    }
    set(tag, "TITLE", tags.title.clone());
    set(tag, "ARTIST", tags.artist.clone());
    set(tag, "ALBUM", tags.album.clone());
    if let Some(number) = tags.track_no {
        set(tag, "TRACKNUMBER", number.to_string());
    }
    if let Some(disc) = tags.disc_no {
        set(tag, "DISCNUMBER", disc.to_string());
    }
    if let Some(year) = &tags.year {
        set(tag, "DATE", year.clone());
    }
    if !tags.quality.is_empty() {
        set(tag, "COMMENT", format!("quality:{}", tags.quality));
    }

    if let Some(cover) = cover {
        if !cover.is_empty() {
            let mime = lofty::picture::MimeType::from_str(cover_mime);
            let picture = lofty::picture::Picture::unchecked(cover.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .build();
            tag.push_picture(picture);
        }
    }

    tagged
        .save_to_path(path, Default::default())
        .map_err(|e| Error::new(format!("save tags failed ({}): {e}", path.display())))
}

/// 写 LRC 歌词旁路文件（`{stem}.lrc`）。
pub fn write_lyrics_sidecar(path: &Path, lyrics: &str) -> Result<()> {
    let sidecar = path.with_extension("lrc");
    std::fs::write(&sidecar, lyrics)
        .map_err(|e| Error::new(format!("write lyrics failed ({}): {e}", sidecar.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(10_957), (2000, 1, 1));
        assert_eq!(civil_from_days(19_430), (2023, 3, 14));
        assert_eq!(civil_from_days(19_751), (2024, 1, 29));
    }

    #[test]
    fn mime_detection() {
        assert_eq!(cover_mime_from_url("https://x/a.jpg!100"), "image/jpeg");
        assert_eq!(cover_mime_from_url("https://x/a.png?param=1"), "image/png");
        assert_eq!(cover_mime_from_url("https://x/a"), "image/jpeg");
    }
}