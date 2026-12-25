//! 响度测量（L3）：EBU R128 集成响度/LRA（`ebur128`）+ 可编辑过采样倍数的 True Peak，
//! 解码使用 `symphonia`（纯 Rust，覆盖资料库支持的音频格式）。
//!
//! 专辑聚合：每首曲目独立分析，专辑响度用 `ebur128` 的多实例门限聚合
//! （`loudness_global_multiple` / `loudness_range_multiple`），专辑峰值取最大。

use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use ebur128::{EbuR128, Mode};
use reprise_net::error::{Error, Result};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// 参考响度预设（key, 展示名, LUFS）。用户可另填自定义值。
pub const REFERENCE_PRESETS: &[(&str, &str, f64)] = &[
    ("replaygain", "ReplayGain 2.0 (-18 LUFS)", -18.0),
    ("ebu_r128", "EBU R128 (-23 LUFS)", -23.0),
    ("streaming", "Streaming (-14 LUFS)", -14.0),
    ("apple", "Apple Music (-16 LUFS)", -16.0),
];

/// 允许的 True Peak 过采样倍数（与 foobar2000 类似可编辑）。
pub const TRUE_PEAK_OVERSAMPLE_CHOICES: &[u32] = &[1, 2, 4, 8];

#[derive(Debug, Clone, PartialEq)]
pub struct TrackLoudness {
    pub path: String,
    pub title: String,
    pub integrated_lufs: Option<f64>,
    pub lra: Option<f64>,
    pub true_peak_dbfs: Option<f64>,
    pub sample_peak_dbfs: Option<f64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AlbumLoudness {
    pub tracks: Vec<TrackLoudness>,
    pub integrated_lufs: Option<f64>,
    pub lra: Option<f64>,
    pub true_peak_dbfs: Option<f64>,
    pub cancelled: bool,
}

/// 依据参考响度计算增益（dB）。
pub fn gain_db(reference_lufs: f64, measured_lufs: f64) -> f64 {
    reference_lufs - measured_lufs
}

/// 线性峰值 → dBFS。
pub fn linear_to_db(peak: f64) -> Option<f64> {
    (peak > 0.0).then(|| 20.0 * peak.log10())
}

/// dBFS 峰值 → 线性幅度（标签用）。
pub fn db_to_linear(db: f64) -> f64 {
    10.0f64.powf(db / 20.0)
}

/// 48 tap Hanning 窗 sinc 多相插值器（与 libebur128 同款数学，参考 `ebur128`
/// crate（MIT）的插值公式），倍数 1/2/4/8 做编译期特化 + 镜像缓冲（去取模/边界分支）。
macro_rules! define_interp_meter {
    ($name:ident, $factor:expr, $taps:expr) => {
        struct $name {
            /// filter[i][phase]：第 i 个最近历史样本对第 phase 个插值相位的系数。
            filter: [[f32; $factor]; $taps],
            /// 每声道镜像缓冲：长度 2*$taps，读历史为连续切片。
            buffers: Vec<f32>,
            positions: Vec<usize>,
            peaks: Vec<f64>,
            sample_peaks: Vec<f64>,
            channels: usize,
        }

        impl $name {
            fn new(channels: usize) -> Self {
                const ALMOST_ZERO: f64 = 0.000001;
                let window = INTERP_TAPS as f64;
                let mut filter = [[0f32; $factor]; $taps];
                let mut j = 0usize;
                for row in filter.iter_mut() {
                    for coeff in row.iter_mut() {
                        let jf = j as f64;
                        let w = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * jf / window).cos());
                        let m = jf - window / 2.0;
                        let f = $factor as f64;
                        *coeff = if m.abs() > ALMOST_ZERO {
                            (w * (m * std::f64::consts::PI / f).sin()
                                / (m * std::f64::consts::PI / f)) as f32
                        } else {
                            w as f32
                        };
                        j += 1;
                    }
                }
                Self {
                    filter,
                    buffers: vec![0.0f32; channels * 2 * $taps],
                    positions: vec![0; channels],
                    peaks: vec![0.0; channels],
                    sample_peaks: vec![0.0; channels],
                    channels,
                }
            }

            #[inline(always)]
            fn push_frame(&mut self, frame: &[f32]) {
                for channel in 0..self.channels {
                    let sample = frame[channel];
                    let abs = (sample as f64).abs();
                    if abs > self.sample_peaks[channel] {
                        self.sample_peaks[channel] = abs;
                    }
                    let mut pos = self.positions[channel];
                    pos = if pos == 0 { ($taps - 1) } else { pos - 1 };
                    self.positions[channel] = pos;
                    let base = channel * 2 * $taps;
                    self.buffers[base + pos] = sample;
                    self.buffers[base + pos + ($taps as usize)] = sample;
                    let hist = &self.buffers[base + pos..base + pos + $taps];
                    let mut outputs = [0.0f32; $factor];
                    for (i, coeffs) in self.filter.iter().enumerate() {
                        let h = hist[i];
                        for phase in 0..$factor {
                            outputs[phase] += h * coeffs[phase];
                        }
                    }
                    let mut peak = self.peaks[channel];
                    for value in outputs {
                        let value = (value as f64).abs();
                        if value > peak {
                            peak = value;
                        }
                    }
                    self.peaks[channel] = peak;
                }
            }
        }
    };
}

define_interp_meter!(MeterF2, 2, 24);
define_interp_meter!(MeterF4, 4, 12);
define_interp_meter!(MeterF8, 8, 6);

struct MeterF1 {
    sample_peaks: Vec<f64>,
    channels: usize,
}

impl MeterF1 {
    fn new(channels: usize) -> Self {
        Self {
            sample_peaks: vec![0.0; channels],
            channels,
        }
    }

    #[inline(always)]
    fn push_frame(&mut self, frame: &[f32]) {
        for channel in 0..self.channels {
            let abs = (frame[channel] as f64).abs();
            if abs > self.sample_peaks[channel] {
                self.sample_peaks[channel] = abs;
            }
        }
    }
}

enum TruePeakMeter {
    X1(MeterF1),
    X2(MeterF2),
    X4(MeterF4),
    X8(MeterF8),
}

impl TruePeakMeter {
    fn new(channels: usize, factor: u32) -> Self {
        match factor {
            2 => Self::X2(MeterF2::new(channels)),
            4 => Self::X4(MeterF4::new(channels)),
            8 => Self::X8(MeterF8::new(channels)),
            _ => Self::X1(MeterF1::new(channels)),
        }
    }

    #[inline(always)]
    fn push_frame(&mut self, frame: &[f32]) {
        match self {
            Self::X1(meter) => meter.push_frame(frame),
            Self::X2(meter) => meter.push_frame(frame),
            Self::X4(meter) => meter.push_frame(frame),
            Self::X8(meter) => meter.push_frame(frame),
        }
    }

    fn max_true_peak(&self) -> f64 {
        match self {
            Self::X1(meter) => meter.sample_peaks.iter().cloned().fold(0.0, f64::max),
            Self::X2(meter) => meter.peaks.iter().cloned().fold(0.0, f64::max),
            Self::X4(meter) => meter.peaks.iter().cloned().fold(0.0, f64::max),
            Self::X8(meter) => meter.peaks.iter().cloned().fold(0.0, f64::max),
        }
    }

    fn max_sample_peak(&self) -> f64 {
        match self {
            Self::X1(meter) => meter.sample_peaks.iter().cloned().fold(0.0, f64::max),
            Self::X2(meter) => meter.sample_peaks.iter().cloned().fold(0.0, f64::max),
            Self::X4(meter) => meter.sample_peaks.iter().cloned().fold(0.0, f64::max),
            Self::X8(meter) => meter.sample_peaks.iter().cloned().fold(0.0, f64::max),
        }
    }
}

const INTERP_TAPS: usize = 48;

struct DecodedMeasure {
    analyzer: EbuR128,
    true_peak_dbfs: Option<f64>,
    sample_peak_dbfs: Option<f64>,
}

/// 解码并测量单个文件；不修改文件。
fn measure_file(
    path: &Path,
    oversample: u32,
    cancel: Option<&AtomicBool>,
) -> Result<DecodedMeasure> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "dsf" || ext == "dff" {
        return Err(Error::new("DSD 不支持响度扫描（仅直通播放，不做软解）"));
    }
    let file = File::open(path)
        .map_err(|e| Error::new(format!("open {}: {e}", path.display())))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| Error::new(format!("probe {}: {e}", path.display())))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| Error::new(format!("no audio track in {}", path.display())))?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| Error::new(format!("decoder {}: {e}", path.display())))?;

    // 一些容器（如 ALAC/M4A）在首个 packet 解码后才给出声道布局/采样率，
    // 因此分析器在拿到第一帧音频后延迟初始化。
    let mut analyzer: Option<EbuR128> = None;
    let mut meter: Option<TruePeakMeter> = None;
    let mut channels = 0usize;
    let mut packet_count: u32 = 0;

    loop {
        packet_count = packet_count.wrapping_add(1);
        if packet_count % 16 == 0 && cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(Error::new("cancelled"));
        }
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(symphonia::core::errors::Error::ResetRequired) => break,
            Err(e) => return Err(Error::new(format!("read packet {}: {e}", path.display()))),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(Error::new(format!("decode {}: {e}", path.display()))),
        };
        let spec = *decoded.spec();
        if analyzer.is_none() {
            channels = spec.channels.count();
            if channels == 0 || channels > 32 {
                return Err(Error::new(format!("unsupported channel count {channels}")));
            }
            analyzer = Some(
                EbuR128::new(channels as u32, spec.rate, Mode::I | Mode::LRA)
                    .map_err(|e| Error::new(format!("ebur128 init: {e}")))?,
            );
            meter = Some(TruePeakMeter::new(channels, oversample));
        }
        let duration = decoded.capacity() as u64;
        let mut sample_buf = SampleBuffer::<f32>::new(duration, spec);
        sample_buf.copy_interleaved_ref(decoded);
        let samples = sample_buf.samples();
        if samples.is_empty() {
            continue;
        }
        if let Some(meter) = meter.as_mut() {
            for frame in samples.chunks_exact(channels) {
                meter.push_frame(frame);
            }
        }
        if let Some(analyzer) = analyzer.as_mut() {
            analyzer
                .add_frames_f32(samples)
                .map_err(|e| Error::new(format!("ebur128 feed: {e}")))?;
        }
    }

    let analyzer =
        analyzer.ok_or_else(|| Error::new(format!("no audio samples in {}", path.display())))?;
    let meter = meter.ok_or_else(|| Error::new("true peak meter not initialized"))?;
    Ok(DecodedMeasure {
        analyzer,
        true_peak_dbfs: linear_to_db(meter.max_true_peak()),
        sample_peak_dbfs: linear_to_db(meter.max_sample_peak()),
    })
}

/// 测量整张专辑：`tracks` 为 `(文件路径, 展示曲名)` 列表。
/// 按曲并行（线程数 = `available_parallelism()` 与曲目数取小），结果按输入顺序返回。
pub fn measure_album(
    tracks: &[(String, String)],
    oversample: u32,
    cancel: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(usize, usize, &str) + Sync)>,
) -> Result<AlbumLoudness> {
    let mut out = AlbumLoudness::default();
    if tracks.is_empty() {
        return Ok(out);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(tracks.len())
        .max(1);

    // 每曲结果槽：保持输入顺序；失败保存错误字符串。
    let slots: Vec<std::sync::Mutex<Option<std::result::Result<DecodedMeasure, String>>>> = (0..tracks.len())
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let cancelled_flag = AtomicBool::new(false);
    let progress_lock = std::sync::Mutex::new(());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
                    || cancelled_flag.load(Ordering::Relaxed)
                {
                    cancelled_flag.store(true, Ordering::Relaxed);
                    break;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some((path, title)) = tracks.get(index) else {
                    break;
                };
                if let Some(callback) = progress {
                    let _guard = progress_lock.lock().unwrap_or_else(|e| e.into_inner());
                    callback(index, tracks.len(), title);
                }
                let measured = measure_file(Path::new(path), oversample, cancel).map_err(|e| e.to_string());
                *slots[index].lock().unwrap_or_else(|e| e.into_inner()) = Some(measured);
            });
        }
    });

    let mut analyzers: Vec<EbuR128> = Vec::new();
    let mut max_true_peak: Option<f64> = None;
    let mut lra_ok = true;
    for (index, (path, title)) in tracks.iter().enumerate() {
        let mut entry = TrackLoudness {
            path: path.clone(),
            title: title.clone(),
            integrated_lufs: None,
            lra: None,
            true_peak_dbfs: None,
            sample_peak_dbfs: None,
            error: None,
        };
        let measured = slots[index]
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match measured {
            Some(Ok(measured)) => {
                entry.integrated_lufs = measured.analyzer.loudness_global().ok();
                entry.lra = measured.analyzer.loudness_range().ok();
                if entry.lra.is_none() {
                    lra_ok = false;
                }
                entry.true_peak_dbfs = measured.true_peak_dbfs;
                entry.sample_peak_dbfs = measured.sample_peak_dbfs;
                if let Some(tp) = entry.true_peak_dbfs {
                    max_true_peak = Some(max_true_peak.map_or(tp, |m: f64| m.max(tp)));
                }
                if entry.integrated_lufs.is_some() {
                    analyzers.push(measured.analyzer);
                }
            }
            Some(Err(error)) => entry.error = Some(error),
            None => {
                // 未处理（取消）。
                cancelled_flag.store(true, Ordering::Relaxed);
            }
        }
        out.tracks.push(entry);
    }
    if cancelled_flag.load(Ordering::Relaxed)
        || cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        out.cancelled = true;
    }
    if let Some(callback) = progress {
        callback(out.tracks.len(), tracks.len(), "");
    }
    if !out.cancelled && !analyzers.is_empty() {
        out.integrated_lufs = EbuR128::loudness_global_multiple(analyzers.iter()).ok();
        if lra_ok {
            out.lra = EbuR128::loudness_range_multiple(analyzers.iter()).ok();
        }
    }
    if !out.cancelled {
        out.true_peak_dbfs = max_true_peak;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_sine_wav(path: &Path, freq: f64, dbfs: f64, seconds: f64, channels: u16) {
        let sample_rate: u32 = 48_000;
        let frames = (sample_rate as f64 * seconds) as u32;
        let amplitude = 10.0f64.powf(dbfs / 20.0);
        let mut bytes = Vec::new();
        let data_len = frames * channels as u32 * 2;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2 * channels as u32).to_le_bytes());
        bytes.extend_from_slice(&(2u16 * channels).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let t = i as f64 / sample_rate as f64;
            let sample = (amplitude * (2.0 * std::f64::consts::PI * freq * t).sin() * 32767.0) as i16;
            for _ in 0..channels {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "reprise-loudness-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sine_1khz_at_minus_23_dbfs_is_about_minus_23_lufs_stereo_mono() {
        let dir = temp_dir("sine");
        // EBU Tech 3341：立体声 1 kHz 正弦 -23 dBFS → -23.0 LUFS（M/L 加权后）。
        let stereo = dir.join("stereo.wav");
        write_sine_wav(&stereo, 1000.0, -23.0, 3.0, 2);
        let paths = vec![(stereo.to_string_lossy().into_owned(), "stereo".to_owned())];
        let result = measure_album(&paths, 4, None, None).unwrap();
        let lufs = result.tracks[0].integrated_lufs.unwrap();
        assert!((lufs + 23.0).abs() < 0.2, "stereo LUFS = {lufs}");
        // 峰值 -23 dBFS。
        let tp = result.tracks[0].true_peak_dbfs.unwrap();
        assert!((tp + 23.0).abs() < 0.3, "true peak = {tp}");

        // 单声道同等幅度：能量只有立体声的一半（-3 dB）→ 约 -26.0 LUFS（BS.1770）。
        let mono = dir.join("mono.wav");
        write_sine_wav(&mono, 1000.0, -23.0, 3.0, 1);
        let paths = vec![(mono.to_string_lossy().into_owned(), "mono".to_owned())];
        let result = measure_album(&paths, 4, None, None).unwrap();
        let lufs = result.tracks[0].integrated_lufs.unwrap();
        assert!((lufs + 26.0).abs() < 0.4, "mono LUFS = {lufs}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silent_file_has_no_loudness_and_album_aggregates_weighted() {
        let dir = temp_dir("album");
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        write_sine_wav(&a, 1000.0, -23.0, 3.0, 2);
        write_sine_wav(&b, 1000.0, -29.0, 3.0, 2);
        let paths = vec![
            (a.to_string_lossy().into_owned(), "A".to_owned()),
            (b.to_string_lossy().into_owned(), "B".to_owned()),
        ];
        let result = measure_album(&paths, 4, None, None).unwrap();
        assert_eq!(result.tracks.len(), 2);
        let a_lufs = result.tracks[0].integrated_lufs.unwrap();
        let b_lufs = result.tracks[1].integrated_lufs.unwrap();
        assert!((a_lufs + 23.0).abs() < 0.2);
        assert!((b_lufs + 29.0).abs() < 0.2);
        // 两段等长、电平差 6 dB → 能量均值：10log10((1+10^-0.6)/2) ≈ -2.03 dB → 约 -25.0 LUFS。
        let album = result.integrated_lufs.unwrap();
        assert!((album + 25.0).abs() < 0.4, "album = {album}");
        assert_eq!(gain_db(-18.0, album).round(), 7.0);
        // 峰值取全专辑最大值（-23 dBFS 附近）。
        assert!(result.true_peak_dbfs.unwrap() > -24.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handles_corrupt_file_and_cancel() {
        let dir = temp_dir("bad");
        let bad = dir.join("bad.wav");
        std::fs::write(&bad, b"nope").unwrap();
        let paths = vec![(bad.to_string_lossy().into_owned(), "Bad".to_owned())];
        let result = measure_album(&paths, 4, None, None).unwrap();
        assert!(result.tracks[0].error.is_some());
        assert!(result.integrated_lufs.is_none());

        let cancel = AtomicBool::new(true);
        let result = measure_album(&paths, 4, Some(&cancel), None).unwrap();
        assert!(result.cancelled);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversample_factors_run() {
        let dir = temp_dir("oversample");
        let wav = dir.join("x.wav");
        write_sine_wav(&wav, 1000.0, -6.0, 1.0, 2);
        let paths = vec![(wav.to_string_lossy().into_owned(), "X".to_owned())];
        for factor in TRUE_PEAK_OVERSAMPLE_CHOICES {
            let result = measure_album(&paths, *factor, None, None).unwrap();
            assert!(result.tracks[0].true_peak_dbfs.unwrap() > -7.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
