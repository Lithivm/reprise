//! Streaming PCM decoding for local playback.

mod downmix;
mod eq;
mod mp4_edit;

pub use eq::{EqBand, EqBandKind, EqConfig, EqChain, EqRuntime, BiquadCoeffs, rbj_coefficients};

#[cfg(windows)]
mod output;
#[cfg(windows)]
pub use output::{
    list_endpoints, Endpoint, OutputError, OutputMode, OutputPath, OutputReason, RenderStream,
};
#[cfg(all(windows, feature = "asio"))]
mod asio;
#[cfg(all(windows, feature = "asio"))]
mod asio_ffi;

/// 当前构建是否包含 ASIO 输出后端（`--features asio`）。
pub const ASIO_AVAILABLE: bool = cfg!(all(windows, feature = "asio"));

/// 是否为 ASIO 端点 id（`asio:<驱动名>`）。
pub fn is_asio_endpoint(id: &str) -> bool {
    id.starts_with("asio:")
}

/// ASIO 端点 id 对应的驱动名。
pub fn asio_endpoint_driver(id: &str) -> Option<&str> {
    id.strip_prefix("asio:")
}

/// 打开 ASIO 驱动的控制面板（阻塞直到面板关闭）。
#[cfg(all(windows, feature = "asio"))]
pub fn open_asio_control_panel(driver: &str) -> std::result::Result<(), String> {
    asio::open_control_panel(driver)
}

#[cfg(not(all(windows, feature = "asio")))]
pub fn open_asio_control_panel(_driver: &str) -> std::result::Result<(), String> {
    Err("当前构建未启用 ASIO 后端".into())
}
#[cfg(windows)]
mod playback;
#[cfg(windows)]
pub use playback::{Playback, PlaybackSnapshot};
#[cfg(windows)]
mod controls;
#[cfg(windows)]
pub use controls::{Player, QueueTrack, RepeatMode};

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use symphonia::core::audio::{AudioBufferRef, SampleBuffer, SignalSpec};
use symphonia::core::codecs::{
    CodecType, Decoder, DecoderOptions, CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC,
    CODEC_TYPE_MP3, CODEC_TYPE_PCM_F32LE, CODEC_TYPE_PCM_S16LE, CODEC_TYPE_PCM_S24LE,
    CODEC_TYPE_PCM_S32LE, CODEC_TYPE_VORBIS,
};
use symphonia::core::errors::{Error, Result};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputPreference {
    #[default]
    ExclusiveWithFallback,
    Exclusive,
    Shared,
}

impl From<bool> for OutputPreference {
    fn from(allow_shared: bool) -> Self {
        if allow_shared {
            Self::ExclusiveWithFallback
        } else {
            Self::Exclusive
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DsdMode {
    #[default]
    Dop,
    Native,
}

impl DsdMode {
    pub fn from_setting(value: &str) -> Self {
        if value == "native" {
            Self::Native
        } else {
            Self::Dop
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    Integer { valid_bits: u32 },
    Float { lossless: bool },
    /// Native DSD 1-bit 位流：每通道每字节 8 个 DSD bit（MSB-first，1 = +1）。
    /// 只经 ASIO 2.2 DSD extension 直通，不做软解或任何 PCM 处理。
    Dsd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceFormat {
    pub codec: CodecType,
    pub signal: SignalSpec,
    pub samples: SampleKind,
    /// DoP 1.1 载体：24-bit PCM 帧内承载 DSD 位流，须独占、禁止任何处理。
    pub dop: bool,
}

impl SourceFormat {
    pub fn codec_label(&self) -> &'static str {
        if matches!(self.samples, SampleKind::Dsd) {
            return "DSD";
        }
        match self.codec {
            CODEC_TYPE_FLAC => "FLAC",
            CODEC_TYPE_ALAC => "ALAC",
            CODEC_TYPE_AAC => "AAC",
            CODEC_TYPE_MP3 => "MP3",
            CODEC_TYPE_VORBIS => "Vorbis",
            CODEC_TYPE_PCM_S16LE => "PCM 16",
            CODEC_TYPE_PCM_S24LE => "PCM 24",
            CODEC_TYPE_PCM_S32LE => "PCM 32",
            CODEC_TYPE_PCM_F32LE => "PCM f32",
            _ => "Unknown",
        }
    }
}

#[derive(Debug)]
pub enum Samples {
    Integer(Vec<i32>),
    Float(Vec<f32>),
    /// Native DSD：按通道连续排列的 DSD 字节（每通道 `frames` 字节）。
    Dsd(Vec<u8>),
}

#[derive(Debug)]
pub struct PcmBlock {
    pub start_frame: u64,
    pub samples: Samples,
}

impl PcmBlock {
    fn len(&self) -> usize {
        match &self.samples {
            Samples::Integer(samples) => samples.len(),
            Samples::Float(samples) => samples.len(),
            Samples::Dsd(samples) => samples.len(),
        }
    }

    fn truncate(&mut self, samples: usize) {
        match &mut self.samples {
            Samples::Integer(values) => values.truncate(samples),
            Samples::Float(values) => values.truncate(samples),
            Samples::Dsd(values) => values.truncate(samples),
        }
    }
    fn discard_prefix(&mut self, frames: usize, channels: usize) {
        let samples_to_discard = frames * channels;
        match &mut self.samples {
            Samples::Integer(samples) => {
                samples.drain(..samples_to_discard);
            }
            Samples::Float(samples) => {
                samples.drain(..samples_to_discard);
            }
            Samples::Dsd(samples) => {
                samples.drain(..samples_to_discard);
            }
        }
        self.start_frame += frames as u64;
    }
}

pub struct TrackDecoder {
    kind: DecoderKind,
}

enum DecoderKind {
    Pcm(PcmDecoder),
    Dop(crate::dsd::DopDecoder),
    NativeDsd(crate::dsd::NativeDsdDecoder),
}

impl TrackDecoder {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_mode(path, DsdMode::Dop)
    }

    pub fn open_with_mode(path: &Path, dsd_mode: DsdMode) -> Result<Self> {
        let mut magic = [0u8; 4];
        let is_dsd = File::open(path)?.read_exact(&mut magic).is_ok()
            && (magic == *b"DSD " || magic == *b"FRM8");
        if is_dsd {
            return match dsd_mode {
                DsdMode::Dop => Ok(Self {
                    kind: DecoderKind::Dop(
                        crate::dsd::DopDecoder::open(path).map_err(Error::IoError)?,
                    ),
                }),
                DsdMode::Native => Ok(Self {
                    kind: DecoderKind::NativeDsd(
                        crate::dsd::NativeDsdDecoder::open(path).map_err(Error::IoError)?,
                    ),
                }),
            };
        }
        Ok(Self {
            kind: DecoderKind::Pcm(PcmDecoder::open(path)?),
        })
    }

    pub fn from_source(input: Box<dyn MediaSource>, hint: &Hint) -> Result<Self> {
        Ok(Self {
            kind: DecoderKind::Pcm(PcmDecoder::from_source(input, hint)?),
        })
    }

    pub fn source_format(&self) -> SourceFormat {
        match &self.kind {
            DecoderKind::Pcm(pcm) => pcm.source,
            DecoderKind::Dop(dop) => dop.source_format(),
            DecoderKind::NativeDsd(dsd) => dsd.source_format(),
        }
    }

    pub fn frame_count(&self) -> Option<u64> {
        match &self.kind {
            DecoderKind::Pcm(pcm) => pcm.frame_count,
            DecoderKind::Dop(dop) => Some(dop.frames()),
            DecoderKind::NativeDsd(dsd) => Some(dsd.frames()),
        }
    }

    pub fn read_block(&mut self) -> Result<Option<PcmBlock>> {
        match &mut self.kind {
            DecoderKind::Pcm(pcm) => pcm.read_block(),
            DecoderKind::Dop(dop) => dop
                .read_block()
                .map(|block| {
                    block.map(|block| PcmBlock {
                        start_frame: block.start_frame,
                        samples: Samples::Integer(block.samples),
                    })
                })
                .map_err(Error::IoError),
            DecoderKind::NativeDsd(dsd) => dsd
                .read_block()
                .map(|block| {
                    block.map(|block| PcmBlock {
                        start_frame: block.start_frame,
                        samples: Samples::Dsd(block.bytes),
                    })
                })
                .map_err(Error::IoError),
        }
    }

    pub fn seek_frame(&mut self, target: u64) -> Result<u64> {
        match &mut self.kind {
            DecoderKind::Pcm(pcm) => pcm.seek_frame(target),
            DecoderKind::Dop(dop) => dop.seek_frame(target).map_err(Error::IoError),
            DecoderKind::NativeDsd(dsd) => dsd.seek_frame(target).map_err(Error::IoError),
        }
    }
}

impl crate::dsd::NativeDsdDecoder {
    fn source_format(&self) -> SourceFormat {
        use symphonia::core::audio::Channels;
        let channels = match self.info().channels {
            1 => Channels::FRONT_LEFT,
            2 => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            _ => unreachable!("NativeDsdDecoder::open 已限制通道数"),
        };
        SourceFormat {
            codec: CODEC_TYPE_PCM_S24LE,
            // 播放器帧单位 = 每通道 1 DSD 字节（8 个 DSD bit），故速率取字节率。
            signal: SignalSpec {
                rate: self.info().sample_rate / 8,
                channels,
            },
            samples: SampleKind::Dsd,
            dop: false,
        }
    }
}

impl crate::dsd::DopDecoder {
    fn source_format(&self) -> SourceFormat {
        use symphonia::core::audio::Channels;
        let channels = match self.info().channels {
            1 => Channels::FRONT_LEFT,
            2 => Channels::FRONT_LEFT | Channels::FRONT_RIGHT,
            _ => unreachable!("DopDecoder::open 已限制通道数"),
        };
        SourceFormat {
            codec: CODEC_TYPE_PCM_S24LE,
            signal: SignalSpec {
                rate: self.info().dop_pcm_rate(),
                channels,
            },
            samples: SampleKind::Integer { valid_bits: 24 },
            dop: true,
        }
    }
}

struct PcmDecoder {
    path: Option<PathBuf>,
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    source: SourceFormat,
    frame_count: Option<u64>,
    next_frame: u64,
    pending: Option<PcmBlock>,
    ready: Option<PcmBlock>,
    edit: Option<std::ops::Range<u64>>,
}

impl PcmDecoder {
    fn open(path: &Path) -> Result<Self> {
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
            hint.with_extension(extension);
        }
        let mut track = Self::from_source(Box::new(File::open(path)?), &hint)?;
        if track.source.codec == CODEC_TYPE_AAC {
            track.edit = mp4_edit::window(
                &mut File::open(path)?,
                track.track as usize,
                track.source.signal.rate,
            )?;
            if let Some(edit) = &track.edit {
                track.frame_count = Some(edit.end - edit.start);
            }
        }
        track.path = Some(path.to_owned());
        Ok(track)
    }

    fn from_source(input: Box<dyn MediaSource>, hint: &Hint) -> Result<Self> {
        let mut reader = symphonia::default::get_probe()
            .format(
                hint,
                MediaSourceStream::new(input, Default::default()),
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )?
            .format;
        let track = reader
            .default_track()
            .ok_or(Error::Unsupported("没有可解码的音轨"))?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let samples = match params.codec {
            CODEC_TYPE_ALAC => {
                let bits = params.extra_data.as_deref().and_then(|data| data.get(5));
                SampleKind::Integer {
                    valid_bits: u32::from(*bits.ok_or(Error::DecodeError("ALAC 缺少有效位深"))?),
                }
            }
            CODEC_TYPE_FLAC => SampleKind::Integer {
                valid_bits: params
                    .bits_per_sample
                    .ok_or(Error::DecodeError("FLAC 缺少有效位深"))?,
            },
            CODEC_TYPE_PCM_S16LE | CODEC_TYPE_PCM_S24LE | CODEC_TYPE_PCM_S32LE => {
                SampleKind::Integer {
                    valid_bits: params
                        .bits_per_sample
                        .ok_or(Error::DecodeError("PCM 缺少有效位深"))?,
                }
            }
            CODEC_TYPE_PCM_F32LE => SampleKind::Float { lossless: true },
            CODEC_TYPE_AAC | CODEC_TYPE_MP3 | CODEC_TYPE_VORBIS => {
                SampleKind::Float { lossless: false }
            }
            _ => return Err(Error::Unsupported("播放器暂不支持此编码")),
        };
        if matches!(samples, SampleKind::Integer { valid_bits } if !(1..=32).contains(&valid_bits))
        {
            return Err(Error::Unsupported("超出 PCM 有效位深范围"));
        }
        let mut decoder =
            symphonia::default::get_codecs().make(&params, &DecoderOptions::default())?;
        let codec = params.codec;
        loop {
            let packet = reader.next_packet()?;
            if packet.track_id() != track_id {
                continue;
            }
            let decoded = decoder.decode(&packet)?;
            if decoded.frames() == 0 {
                continue;
            }
            let signal = *decoded.spec();
            let source = SourceFormat {
                codec,
                signal,
                samples,
                dop: false,
            };
            let frame_count = params.n_frames.filter(|_| {
                params.time_base.is_none_or(|time_base| {
                    u64::from(time_base.numer) * u64::from(signal.rate)
                        == u64::from(time_base.denom)
                })
            });
            let next_frame = decoded.frames() as u64;
            let pending = Some(PcmBlock {
                start_frame: 0,
                samples: copy_samples(decoded, samples)?,
            });
            return Ok(Self {
                path: None,
                reader,
                decoder,
                track: track_id,
                source,
                frame_count,
                next_frame,
                pending,
                ready: None,
                edit: None,
            });
        }
    }

    fn read_block(&mut self) -> Result<Option<PcmBlock>> {
        if let Some(block) = self.ready.take() {
            return Ok(Some(block));
        }
        loop {
            if self.pending.is_none()
                && self
                    .edit
                    .as_ref()
                    .is_some_and(|edit| self.next_frame >= edit.end)
            {
                return Ok(None);
            }
            let Some(mut block) = self.read_raw_block()? else {
                return Ok(None);
            };
            let Some(edit) = &self.edit else {
                return Ok(Some(block));
            };
            if block.start_frame >= edit.end {
                return Ok(None);
            }
            let channels = self.source.signal.channels.count();
            let block_end = block.start_frame + (block.len() / channels) as u64;
            if block_end <= edit.start {
                continue;
            }
            let discard = edit.start.saturating_sub(block.start_frame);
            block.discard_prefix(discard as usize, channels);
            let kept = (block_end.min(edit.end) - block.start_frame) as usize;
            block.truncate(kept * channels);
            block.start_frame -= edit.start;
            return Ok(Some(block));
        }
    }

    fn read_raw_block(&mut self) -> Result<Option<PcmBlock>> {
        if let Some(block) = self.pending.take() {
            return Ok(Some(block));
        }
        loop {
            let packet = match self.reader.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(error)) if error.kind() == ErrorKind::UnexpectedEof => {
                    if self.source.samples != (SampleKind::Float { lossless: false })
                        && self
                            .frame_count
                            .is_some_and(|expected| self.next_frame < expected)
                    {
                        return Err(error.into());
                    }
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = self.decoder.decode(&packet)?;
            if decoded.frames() == 0 {
                continue;
            }
            if *decoded.spec() != self.source.signal {
                return Err(Error::ResetRequired);
            }
            let start_frame = self.next_frame;
            let frames = decoded.frames() as u64;
            let samples = copy_samples(decoded, self.source.samples)?;
            self.next_frame += frames;
            return Ok(Some(PcmBlock {
                start_frame,
                samples,
            }));
        }
    }

    pub fn seek_frame(&mut self, target: u64) -> Result<u64> {
        // 压缩编码优先走 reader 原地 seek：重开文件后从头前滚解码到目标位置，
        // 中段 seek 会先解码几十秒音频，表现为明显卡顿。但仅限经位精确验证的
        // 编码（FLAC/ALAC/MP3：帧对齐无解码器 priming 差异，测试比对全量解码样本）。
        // AAC/Vorbis 有 priming 状态，seek 后样本与全量解码有微差，保持重开前滚。
        let fast_seek = matches!(
            self.source.codec,
            CODEC_TYPE_FLAC | CODEC_TYPE_ALAC | CODEC_TYPE_MP3 | CODEC_TYPE_PCM_S16LE
                | CODEC_TYPE_PCM_S24LE | CODEC_TYPE_PCM_S32LE | CODEC_TYPE_PCM_F32LE
        );
        if fast_seek {
            let target = self.frame_count.map_or(target, |count| target.min(count));
            let seek_target = self
                .frame_count
                .map_or(target, |count| target.min(count.saturating_sub(1)));
            match self.reader.seek(
                SeekMode::Accurate,
                SeekTo::TimeStamp {
                    ts: seek_target,
                    track_id: self.track,
                },
            ) {
                Ok(landed) => {
                    self.decoder.reset();
                    self.pending = None;
                    self.ready = None;
                    self.next_frame = landed.actual_ts;
                    return self.advance_to(target);
                }
                // reader seek 失败（无 seek 表且扫描失败等）：回退到重开文件前滚。
                Err(_) => {}
            }
        }
        let path = self
            .path
            .as_deref()
            .ok_or(Error::Unsupported("该音频源无法重新打开"))?;
        let mut replacement = Self::open(path)?;
        let actual = replacement.advance_to(target)?;
        *self = replacement;
        Ok(actual)
    }

    fn advance_to(&mut self, target: u64) -> Result<u64> {
        let channels = self.source.signal.channels.count();
        while let Some(mut block) = self.read_block()? {
            let end = block.start_frame + (block.len() / channels) as u64;
            if end > target {
                let discard = target.saturating_sub(block.start_frame);
                block.discard_prefix(discard as usize, channels);
                let actual = block.start_frame;
                self.ready = Some(block);
                return Ok(actual);
            }
        }
        Ok(self.edit.as_ref().map_or(self.next_frame, |edit| {
            self.next_frame.min(edit.end).saturating_sub(edit.start)
        }))
    }
}

fn copy_samples(decoded: AudioBufferRef<'_>, kind: SampleKind) -> Result<Samples> {
    let capacity = decoded.capacity() as u64;
    let spec = *decoded.spec();
    match kind {
        SampleKind::Integer { valid_bits } => {
            if !matches!(
                decoded,
                AudioBufferRef::S8(_)
                    | AudioBufferRef::S16(_)
                    | AudioBufferRef::S24(_)
                    | AudioBufferRef::S32(_)
            ) {
                return Err(Error::DecodeError("整数音轨未返回有符号整数样本"));
            }
            let mut pcm = SampleBuffer::<i32>::new(capacity, spec);
            pcm.copy_interleaved_ref(decoded);
            Ok(Samples::Integer(
                pcm.samples()
                    .iter()
                    .map(|sample| sample >> (32 - valid_bits))
                    .collect(),
            ))
        }
        SampleKind::Float { .. } => {
            let mut pcm = SampleBuffer::<f32>::new(capacity, spec);
            pcm.copy_interleaved_ref(decoded);
            Ok(Samples::Float(pcm.samples().to_vec()))
        }
        SampleKind::Dsd => Err(Error::DecodeError("PCM 解码器不处理 native DSD")),
    }
}
