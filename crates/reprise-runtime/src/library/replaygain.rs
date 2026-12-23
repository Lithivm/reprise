//! 播放归一化（ReplayGain / R128）标签解析与增益计算，纯函数、不做 DSP。
//!
//! - 标签读取：`REPLAYGAIN_TRACK/ALBUM_GAIN`、`REPLAYGAIN_TRACK/ALBUM_PEAK`（线性峰值）；
//!   缺失时回退 `R128_TRACK/ALBUM_GAIN`（Q7.8 整数、相对 -23 LUFS，换算到 -18 LUFS 须 +5 dB）。
//! - 计算：按模式选择 track / album 增益（album 无专辑增益回退 track），加 preamp；
//!   防削波开启且有峰值时，把总增益压到不超过 `-20*log10(peak)`；仅有 R128 无峰值时不做削波预测。

use std::path::Path;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;
use reprise_net::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayGainMode {
    #[default]
    Off,
    Track,
    Album,
}

impl ReplayGainMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "track" => Self::Track,
            "album" => Self::Album,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayGainSettings {
    pub mode: ReplayGainMode,
    pub preamp_db: f64,
    pub prevent_clipping: bool,
}

impl Default for ReplayGainSettings {
    fn default() -> Self {
        Self {
            mode: ReplayGainMode::Off,
            preamp_db: 0.0,
            prevent_clipping: true,
        }
    }
}

/// 从文件标签解析出的原始增益值；R128 保留 Q7.8 整数。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayGainTagValues {
    pub track_gain_db: Option<f64>,
    pub track_peak: Option<f64>,
    pub album_gain_db: Option<f64>,
    pub album_peak: Option<f64>,
    pub r128_track_gain_q78: Option<i64>,
    pub r128_album_gain_q78: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayGainSource {
    Track,
    Album,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaybackGain {
    /// 应用 preamp 与防削波限制后的最终增益（dB）。
    pub gain_db: f64,
    pub source: ReplayGainSource,
    pub clipping_limited: bool,
}

/// 解析 dB 文本标签（如 `+3.21 dB`、`-4.56 dB`，也接受无单位数字）。
pub fn parse_gain_db(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let without_unit = trimmed
        .strip_suffix("dB")
        .or_else(|| trimmed.strip_suffix("db"))
        .or_else(|| trimmed.strip_suffix("DB"))
        .unwrap_or(trimmed)
        .trim();
    let value = without_unit.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// 解析线性峰值（`REPLAYGAIN_*_PEAK`，1.0 = 0 dBFS）。
pub fn parse_peak(raw: &str) -> Option<f64> {
    let value = raw.trim().parse::<f64>().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

/// R128 Q7.8 增益（相对 -23 LUFS）换算为 ReplayGain 参考（-18 LUFS）的 dB 增益。
pub fn r128_to_replaygain(q78: i64) -> f64 {
    q78 as f64 / 256.0 + 5.0
}

fn parse_r128_q78(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok()
}

/// 读取文件的 ReplayGain / R128 标签值；无标签文件返回全 None。
pub fn read_replaygain_tags(path: &Path) -> Result<ReplayGainTagValues> {
    let tagged = lofty::read_from_path(path)
        .map_err(|e| Error::new(format!("read replaygain tags {}: {e}", path.display())))?;
    let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
        return Ok(ReplayGainTagValues::default());
    };
    Ok(ReplayGainTagValues {
        track_gain_db: tag
            .get_string(ItemKey::ReplayGainTrackGain)
            .and_then(parse_gain_db),
        track_peak: tag
            .get_string(ItemKey::ReplayGainTrackPeak)
            .and_then(parse_peak),
        album_gain_db: tag
            .get_string(ItemKey::ReplayGainAlbumGain)
            .and_then(parse_gain_db),
        album_peak: tag
            .get_string(ItemKey::ReplayGainAlbumPeak)
            .and_then(parse_peak),
        r128_track_gain_q78: tag
            .get_string(ItemKey::R128TrackGain)
            .and_then(parse_r128_q78),
        r128_album_gain_q78: tag
            .get_string(ItemKey::R128AlbumGain)
            .and_then(parse_r128_q78),
    })
}

/// 计算应应用到播放的增益；`off` 或无可用增益时返回 `None`。
pub fn compute_playback_gain(
    tags: &ReplayGainTagValues,
    settings: &ReplayGainSettings,
) -> Option<PlaybackGain> {
    let (gain_db, peak, source) = match settings.mode {
        ReplayGainMode::Off => return None,
        ReplayGainMode::Track => {
            let gain = tags
                .track_gain_db
                .or_else(|| tags.r128_track_gain_q78.map(r128_to_replaygain))?;
            (gain, tags.track_peak, ReplayGainSource::Track)
        }
        ReplayGainMode::Album => {
            if let Some(gain) = tags.album_gain_db {
                (gain, tags.album_peak, ReplayGainSource::Album)
            } else if let Some(gain) = tags.r128_album_gain_q78.map(r128_to_replaygain) {
                (gain, tags.album_peak, ReplayGainSource::Album)
            } else if let Some(gain) = tags.track_gain_db {
                (gain, tags.track_peak, ReplayGainSource::Track)
            } else if let Some(gain) = tags.r128_track_gain_q78.map(r128_to_replaygain) {
                (gain, tags.track_peak, ReplayGainSource::Track)
            } else {
                return None;
            }
        }
    };

    let mut total = gain_db + settings.preamp_db;
    let mut clipping_limited = false;
    if settings.prevent_clipping {
        if let Some(peak) = peak.filter(|p| p.is_finite() && *p > 0.0) {
            let max_gain = -20.0 * peak.log10();
            if total > max_gain {
                total = max_gain;
                clipping_limited = true;
            }
        }
    }
    Some(PlaybackGain {
        gain_db: total,
        source,
        clipping_limited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::edit::{write_replaygain_tags, ReplayGainTags};

    fn settings(mode: ReplayGainMode, preamp_db: f64, prevent_clipping: bool) -> ReplayGainSettings {
        ReplayGainSettings {
            mode,
            preamp_db,
            prevent_clipping,
        }
    }

    #[test]
    fn parses_gain_peak_and_r128_strings() {
        assert_eq!(parse_gain_db("+3.21 dB"), Some(3.21));
        assert_eq!(parse_gain_db("-4.56 dB"), Some(-4.56));
        assert_eq!(parse_gain_db("  -1.5  "), Some(-1.5));
        assert_eq!(parse_gain_db("NaN dB"), None);
        assert_eq!(parse_gain_db("loud"), None);
        assert_eq!(parse_peak("0.891251"), Some(0.891251));
        assert_eq!(parse_peak("0"), None);
        assert_eq!(parse_peak("-0.5"), None);
        assert_eq!(r128_to_replaygain(-768), 2.0);
        assert_eq!(r128_to_replaygain(0), 5.0);
    }

    #[test]
    fn off_and_missing_gain_return_none() {
        let tags = ReplayGainTagValues {
            track_gain_db: Some(-5.0),
            ..Default::default()
        };
        assert_eq!(
            compute_playback_gain(&tags, &settings(ReplayGainMode::Off, 0.0, true)),
            None
        );
        let empty = ReplayGainTagValues::default();
        assert_eq!(
            compute_playback_gain(&empty, &settings(ReplayGainMode::Track, 0.0, true)),
            None
        );
        assert_eq!(
            compute_playback_gain(&empty, &settings(ReplayGainMode::Album, 0.0, true)),
            None
        );
    }

    #[test]
    fn track_mode_applies_preamp_and_peak_clipping_limit() {
        let tags = ReplayGainTagValues {
            track_gain_db: Some(-5.0),
            track_peak: Some(0.5),
            album_gain_db: Some(-6.0),
            album_peak: Some(0.25),
            ..Default::default()
        };
        let gain = compute_playback_gain(
            &tags,
            &settings(ReplayGainMode::Track, 1.0, true),
        )
        .unwrap();
        assert_eq!(gain.source, ReplayGainSource::Track);
        assert!(!gain.clipping_limited);
        assert!((gain.gain_db - (-4.0)).abs() < 1e-9);

        // +3 dB 会把 0.9 峰值推到削波以上，压到 -20*log10(0.9)。
        let hot = ReplayGainTagValues {
            track_gain_db: Some(3.0),
            track_peak: Some(0.9),
            ..Default::default()
        };
        let limited =
            compute_playback_gain(&hot, &settings(ReplayGainMode::Track, 0.0, true)).unwrap();
        assert!(limited.clipping_limited);
        assert!((limited.gain_db - (-20.0 * 0.9f64.log10())).abs() < 1e-9);
        let unlimited =
            compute_playback_gain(&hot, &settings(ReplayGainMode::Track, 0.0, false)).unwrap();
        assert!(!unlimited.clipping_limited);
        assert_eq!(unlimited.gain_db, 3.0);
    }

    #[test]
    fn album_mode_prefers_album_then_falls_back_to_track_with_matching_peak() {
        let both = ReplayGainTagValues {
            track_gain_db: Some(-5.0),
            track_peak: Some(0.5),
            album_gain_db: Some(-7.0),
            album_peak: Some(0.8),
            ..Default::default()
        };
        let gain = compute_playback_gain(&both, &settings(ReplayGainMode::Album, 0.0, true)).unwrap();
        assert_eq!(gain.source, ReplayGainSource::Album);
        assert_eq!(gain.gain_db, -7.0);

        // 无专辑增益 → 回退 track 增益与 track 峰值。
        let track_only = ReplayGainTagValues {
            track_gain_db: Some(8.0),
            track_peak: Some(0.5),
            ..Default::default()
        };
        let gain =
            compute_playback_gain(&track_only, &settings(ReplayGainMode::Album, 0.0, true)).unwrap();
        assert_eq!(gain.source, ReplayGainSource::Track);
        assert!(gain.clipping_limited);
        assert!((gain.gain_db - (-20.0 * 0.5f64.log10())).abs() < 1e-9);
    }

    #[test]
    fn r128_fallback_converts_gain_and_skips_clipping_without_peak() {
        let r128 = ReplayGainTagValues {
            r128_track_gain_q78: Some(-768), // -3 dB @ -23 LUFS → +2 dB @ -18 LUFS
            r128_album_gain_q78: Some(-1024), // -4 dB @ -23 LUFS → +1 dB @ -18 LUFS
            ..Default::default()
        };
        let track = compute_playback_gain(&r128, &settings(ReplayGainMode::Track, 0.0, true)).unwrap();
        assert_eq!(track.source, ReplayGainSource::Track);
        assert_eq!(track.gain_db, 2.0);
        assert!(!track.clipping_limited);

        let album = compute_playback_gain(&r128, &settings(ReplayGainMode::Album, 0.0, true)).unwrap();
        assert_eq!(album.source, ReplayGainSource::Album);
        assert_eq!(album.gain_db, 1.0);
        assert!(!album.clipping_limited);

        // ReplayGain 增益优先于 R128。
        let mixed = ReplayGainTagValues {
            track_gain_db: Some(-2.5),
            r128_track_gain_q78: Some(0),
            ..Default::default()
        };
        let gain = compute_playback_gain(&mixed, &settings(ReplayGainMode::Track, 0.0, true)).unwrap();
        assert_eq!(gain.gain_db, -2.5);
    }

    #[test]
    fn reads_replaygain_tags_from_audio_file() {
        let dir = std::env::temp_dir().join(format!(
            "reprise-library-replaygain-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.wav");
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
        std::fs::write(&path, bytes).unwrap();

        write_replaygain_tags(
            &path,
            &ReplayGainTags {
                track_gain_db: -3.25,
                track_peak: 0.8125,
                album_gain_db: Some(-4.5),
                album_peak: Some(0.9),
                r128_track_gain_db: None,
                r128_album_gain_db: None,
            },
        )
        .unwrap();
        let values = read_replaygain_tags(&path).unwrap();
        assert_eq!(values.track_gain_db, Some(-3.25));
        assert_eq!(values.track_peak, Some(0.8125));
        assert_eq!(values.album_gain_db, Some(-4.5));
        assert_eq!(values.album_peak, Some(0.9));
        assert_eq!(values.r128_track_gain_q78, None);

        let gain = compute_playback_gain(
            &values,
            &settings(ReplayGainMode::Album, 0.5, true),
        )
        .unwrap();
        assert_eq!(gain.source, ReplayGainSource::Album);
        assert!((gain.gain_db - (-4.0)).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
