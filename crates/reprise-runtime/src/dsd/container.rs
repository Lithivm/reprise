//! DSD 容器解复用（DSF 1.01 / DSDIFF，仅直通播放，不做软解）。
//!
//! 行为基准：DSF 1.01 / DSDIFF 规范，以及 `dsd2pcm` 0.3.5（MIT OR Apache-2.0）
//! 的边界检查与位序处理：DSF 的 `bits_per_sample = 1` 字节内为 LSB-first，
//! 读出后统一反转为 MSB-first、1 = +1，与 DFF 及 DoP 1.1 对齐。

use std::io::{self, Read, Seek, SeekFrom};

const MAX_METADATA: u64 = 16 << 20;
const MAX_CHANNELS: u32 = 6;
const MAX_BLOCK: u32 = 1 << 20;
const IDLE: u8 = 0x69;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DsdVariant {
    Dsf,
    Dff,
}

impl DsdVariant {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dsf => "DSF",
            Self::Dff => "DFF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DsdInfo {
    pub variant: DsdVariant,
    pub channels: u16,
    /// DSD 位率（Hz），如 2_822_400（DSD64）。
    pub sample_rate: u32,
    /// 每通道 DSD 位数。
    pub samples: u64,
}

impl DsdInfo {
    /// DSD 倍率标签（DSD64/128/256/512/1024）。
    pub fn rate_label(&self) -> String {
        let base = if self.sample_rate % 48_000 == 0 {
            48_000
        } else {
            44_100
        };
        format!("DSD{}", self.sample_rate / base)
    }

    /// DoP 1.1 的 PCM 载体采样率（DSD 位率 / 16）。
    pub fn dop_pcm_rate(&self) -> u32 {
        self.sample_rate / 16
    }

    /// DoP 1.1 的 PCM 帧数（每帧承载每通道 16 个 DSD bit）。
    pub fn dop_frames(&self) -> u64 {
        self.samples / 16
    }

    pub fn duration_ms(&self) -> i64 {
        // 四舍五入到毫秒，与 lofty 的 DSF 属性一致（2.902 ms → 3 ms）。
        ((self.samples as u128 * 1000 + u128::from(self.sample_rate / 2))
            / u128::from(self.sample_rate)) as i64
    }

    pub fn bytes_per_channel(&self) -> u64 {
        self.samples.div_ceil(8)
    }
}

/// 统一输出 MSB-first、1 = +1、按通道连续排列的 DSD 字节流。
pub struct DsdStream<R: Read + Seek> {
    reader: R,
    info: DsdInfo,
    metadata: Option<Vec<u8>>,
    data_start: u64,
    block: usize,
    lsb_first: bool,
    /// 逻辑位置：每通道已消费的字节数。
    pos: u64,
    buf: Vec<u8>,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn check_rate(rate: u32) -> io::Result<()> {
    for base in [44_100u32, 48_000] {
        for mult in [64u32, 128, 256, 512, 1024] {
            if rate == base * mult {
                return Ok(());
            }
        }
    }
    Err(err(format!("不支持的 DSD 采样率 {rate} Hz")))
}

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
fn be_u16(b: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([b[off], b[off + 1]])
}
fn be_u32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

impl<R: Read + Seek> DsdStream<R> {
    pub fn open(reader: R) -> io::Result<Self> {
        let mut reader = reader;
        let file_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        let mut head = [0u8; 4];
        reader.read_exact(&mut head)?;
        reader.seek(SeekFrom::Start(0))?;
        match &head {
            b"DSD " => Self::open_dsf(reader, file_len),
            b"FRM8" => Self::open_dff(reader, file_len),
            _ => Err(err("不是 DSF 或 DFF 文件")),
        }
    }

    fn open_dsf(mut reader: R, file_len: u64) -> io::Result<Self> {
        let mut hdr = [0u8; 28];
        reader.read_exact(&mut hdr)?;
        if &hdr[0..4] != b"DSD " || le_u64(&hdr, 4) != 28 {
            return Err(err("DSF 'DSD ' 头无效"));
        }
        let meta_ptr = le_u64(&hdr, 20);

        let mut fmt_head = [0u8; 12];
        reader.read_exact(&mut fmt_head)?;
        if &fmt_head[0..4] != b"fmt " {
            return Err(err("DSF 'fmt ' 块缺失"));
        }
        let fmt_size = le_u64(&fmt_head, 4);
        if !(52..=4096).contains(&fmt_size) {
            return Err(err(format!("DSF 'fmt ' 块大小 {fmt_size} 无效")));
        }
        let mut body = [0u8; 40];
        reader.read_exact(&mut body)?;
        reader.seek(SeekFrom::Current((fmt_size - 52) as i64))?;
        let version = le_u32(&body, 0);
        let format_id = le_u32(&body, 4);
        let channels = le_u32(&body, 12);
        let rate = le_u32(&body, 16);
        let bits = le_u32(&body, 20);
        let samples = le_u64(&body, 24);
        let block = le_u32(&body, 32);
        if version != 1 || format_id != 0 {
            return Err(err(format!("不支持的 DSF 版本 {version} / 格式 {format_id}")));
        }
        if !(1..=MAX_CHANNELS).contains(&channels) {
            return Err(err(format!("DSF 声道数 {channels} 无效")));
        }
        check_rate(rate)?;
        if bits != 1 {
            return Err(err(format!("DSF 每样本位数 {bits} 不是原始 DSD(1)")));
        }
        if block == 0 || block > MAX_BLOCK {
            return Err(err(format!("DSF 块大小 {block} 无效")));
        }

        let mut data_head = [0u8; 12];
        reader.read_exact(&mut data_head)?;
        if &data_head[0..4] != b"data" {
            return Err(err("DSF 'data' 块缺失"));
        }
        let data_size = le_u64(&data_head, 4);
        if data_size < 12 {
            return Err(err("DSF 'data' 块过小"));
        }
        let data_start = reader.stream_position()?;
        let data_len = data_size - 12;
        if data_start.checked_add(data_len).is_none_or(|end| end > file_len) {
            return Err(err("DSF 'data' 数据超出文件末尾"));
        }
        let bytes_per_ch = samples.div_ceil(8);
        let needed = bytes_per_ch
            .div_ceil(u64::from(block))
            .checked_mul(u64::from(block))
            .and_then(|v| v.checked_mul(u64::from(channels)));
        if needed.is_none_or(|n| n > data_len) {
            return Err(err("DSF 采样数超出音频数据长度"));
        }
        let metadata = if meta_ptr != 0
            && meta_ptr >= data_start + data_len
            && meta_ptr < file_len
            && file_len - meta_ptr <= MAX_METADATA
        {
            reader.seek(SeekFrom::Start(meta_ptr))?;
            let mut buf = vec![0u8; (file_len - meta_ptr) as usize];
            reader.read_exact(&mut buf)?;
            Some(buf)
        } else {
            None
        };

        Ok(Self {
            reader,
            info: DsdInfo {
                variant: DsdVariant::Dsf,
                channels: channels as u16,
                sample_rate: rate,
                samples,
            },
            metadata,
            data_start,
            block: block as usize,
            lsb_first: true,
            pos: 0,
            buf: Vec::new(),
        })
    }

    fn open_dff(mut reader: R, file_len: u64) -> io::Result<Self> {
        let mut hdr = [0u8; 12];
        reader.read_exact(&mut hdr)?;
        if &hdr[0..4] != b"FRM8" {
            return Err(err("DSDIFF 'FRM8' 头无效"));
        }
        let form_size = be_u32(&hdr, 4);
        if u64::from(form_size) + 8 > file_len {
            return Err(err("DSDIFF 表单超出文件末尾"));
        }
        let form_end = u64::from(form_size) + 8;
        reader.seek(SeekFrom::Start(8))?;
        let mut form_type = [0u8; 4];
        reader.read_exact(&mut form_type)?;
        if &form_type != b"DSD " {
            return Err(err("DSDIFF 表单类型不是 'DSD '"));
        }

        let mut rate = None;
        let mut channels = None;
        let mut compressed = None;
        let mut samples = None;
        let mut data_start = None;
        let mut data_len = None;
        let mut metadata = None;
        let mut pos = 12u64;

        while pos < form_end {
            let mut chunk = [0u8; 8];
            if form_end - pos < 8 {
                return Err(err("DSDIFF 块头截断"));
            }
            reader.seek(SeekFrom::Start(pos))?;
            reader.read_exact(&mut chunk)?;
            let id = &chunk[0..4];
            let size = u64::from(be_u32(&chunk, 4));
            let body_start = pos + 8;
            let body_end = body_start.checked_add(size).ok_or_else(|| err("DSDIFF 块大小溢出"))?;
            if body_end > form_end {
                return Err(err("DSDIFF 块超出表单末尾"));
            }
            match id {
                b"PROP" => {
                    let mut body = vec![0u8; size as usize];
                    reader.read_exact(&mut body)?;
                    if body.len() < 4 || &body[0..4] != b"SNDR" {
                        return Err(err("DSDIFF 'PROP' 缺少 'SNDR'"));
                    }
                    let mut p = 4usize;
                    while p + 8 <= body.len() {
                        let cid = &body[p..p + 4];
                        let csize = be_u32(&body, p + 4) as usize;
                        let cbody = p + 8;
                        if cbody + csize > body.len() {
                            return Err(err("DSDIFF 属性块截断"));
                        }
                        match cid {
                            b"FS  " if csize == 4 => rate = Some(be_u32(&body, cbody)),
                            b"CHNL" if csize >= 2 => channels = Some(usize::from(be_u16(&body, cbody))),
                            b"CMPR" if csize >= 4 => compressed = Some(body[cbody..cbody + 4].to_vec()),
                            b"DSDI" if csize >= 8 => samples = Some(u64::from(be_u32(&body, cbody + 4))),
                            _ => {}
                        }
                        p = cbody + csize + (csize % 2);
                    }
                }
                b"DSD " => {
                    data_start = Some(body_start);
                    data_len = Some(size);
                }
                b"ID3 " if size <= MAX_METADATA => {
                    let mut buf = vec![0u8; size as usize];
                    reader.read_exact(&mut buf)?;
                    metadata = Some(buf);
                }
                _ => {}
            }
            pos = body_end + (size % 2);
        }

        let rate = rate.ok_or_else(|| err("DSDIFF 缺少 'FS  ' 采样率"))?;
        let channels = channels.ok_or_else(|| err("DSDIFF 缺少 'CHNL' 声道数"))?;
        let samples = samples.ok_or_else(|| err("DSDIFF 缺少 'DSDI' 采样数"))?;
        let data_start = data_start.ok_or_else(|| err("DSDIFF 缺少 'DSD ' 音频块"))?;
        let data_len = data_len.ok_or_else(|| err("DSDIFF 缺少 'DSD ' 音频块"))?;
        if compressed.as_deref() != Some(b"DSD ") {
            return Err(err("DSDIFF 不是未压缩 DSD（仅支持 'DSD ' 压缩标识）"));
        }
        if !(1..=MAX_CHANNELS as usize).contains(&channels) {
            return Err(err(format!("DSDIFF 声道数 {channels} 无效")));
        }
        check_rate(rate)?;
        let bytes_per_ch = samples.div_ceil(8);
        if data_len < bytes_per_ch * channels as u64 {
            return Err(err("DSDIFF 音频数据长度不足"));
        }

        Ok(Self {
            reader,
            info: DsdInfo {
                variant: DsdVariant::Dff,
                channels: channels as u16,
                sample_rate: rate,
                samples,
            },
            metadata,
            data_start,
            block: 1,
            lsb_first: false,
            pos: 0,
            buf: Vec::new(),
        })
    }

    pub fn info(&self) -> DsdInfo {
        self.info
    }

    /// 内嵌 ID3v2 标签字节（DSF 位于 metadata_offset，DFF 位于 'ID3 ' 块）。
    pub fn metadata(&self) -> Option<&[u8]> {
        self.metadata.as_deref()
    }

    pub fn pos_bytes_per_channel(&self) -> u64 {
        self.pos
    }

    pub fn seek_bytes(&mut self, bytes_per_channel: u64) -> io::Result<()> {
        if bytes_per_channel > self.info.bytes_per_channel() {
            return Err(err("DSD 定位超出音频末尾"));
        }
        self.pos = bytes_per_channel;
        Ok(())
    }

    /// 读取至多 `max_bytes_per_channel` 字节/通道；返回实际读到的每通道字节数。
    /// `out` 按通道连续排列（ch0[0..n], ch1[0..n], ...），调用方按帧交错打包 DoP。
    pub fn read_bytes(&mut self, max_bytes_per_channel: usize, out: &mut Vec<u8>) -> io::Result<usize> {
        let ch = usize::from(self.info.channels);
        let total = self.info.bytes_per_channel();
        let deliver = (max_bytes_per_channel as u64).min(total.saturating_sub(self.pos)) as usize;
        if deliver == 0 {
            return Ok(0);
        }
        out.clear();
        out.resize(deliver * ch, 0);
        if self.info.variant == DsdVariant::Dff {
            // DFF 音频按通道交错存储；一次读完整个请求范围再按通道拆分。
            self.reader
                .seek(SeekFrom::Start(self.data_start + self.pos * ch as u64))?;
            self.buf.resize(deliver * ch, 0);
            self.reader.read_exact(&mut self.buf)?;
            for frame in 0..deliver {
                for c in 0..ch {
                    out[c * deliver + frame] = self.buf[frame * ch + c];
                }
            }
            self.pos += deliver as u64;
        } else {
            let mut cur = self.pos;
            let mut left = deliver;
            let mut written = 0;
            let block = self.block;
            while left > 0 {
                let b = cur / block as u64;
                let lo = (cur % block as u64) as usize;
                let hi =
                    ((cur + left as u64).min((b + 1) * block as u64) - b * block as u64) as usize;
                let n = hi - lo;
                let group_size = block * ch;
                self.reader
                    .seek(SeekFrom::Start(self.data_start + b * group_size as u64))?;
                self.buf.resize(group_size, 0);
                self.reader.read_exact(&mut self.buf)?;
                for c in 0..ch {
                    let src = &self.buf[c * block + lo..c * block + hi];
                    let dst = &mut out[c * deliver + written..c * deliver + written + n];
                    if self.lsb_first {
                        for (d, s) in dst.iter_mut().zip(src) {
                            *d = s.reverse_bits();
                        }
                    } else {
                        dst.copy_from_slice(src);
                    }
                }
                written += n;
                cur += n as u64;
                left -= n;
            }
            self.pos = cur;
        }
        if self.pos == total {
            // 末字节多余位不是有效 DSD 样本，填静音 idle 图样避免满幅阶跃。
            let pad = (total * 8 - self.info.samples) as u32;
            if pad > 0 {
                let mask = ((1u16 << pad) - 1) as u8;
                for c in 0..ch {
                    if let Some(last) = out.get_mut(c * deliver + deliver - 1) {
                        *last = (*last & !mask) | (IDLE & mask);
                    }
                }
            }
        }
        Ok(deliver)
    }
}
