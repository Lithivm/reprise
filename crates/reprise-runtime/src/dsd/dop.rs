//! DoP 1.1（DSD over PCM）位打包，仅直通，不做软解、增益、音量或重采样。
//!
//! 行为基准：DoP open Standard v1.1（<https://dsd-guide.com/dop-open-standard>）。
//! 每个 24-bit PCM 字的高 8 位为 marker（0x05 / 0xFA 逐帧交替），低 16 位为
//! 同一通道连续 2 个 DSD 字节（较早字节在高 8 位，MSB-first，1 = +1）；
//! 载体 PCM 速率 = DSD 位率 / 16（DSD64 → 176.4 kHz）。

use std::fs::File;
use std::io;
use std::path::Path;

use super::container::{DsdInfo, DsdStream};

pub const MARKERS: [u8; 2] = [0x05, 0xFA];
const FRAMES_PER_READ: usize = 4096;

#[derive(Clone, Debug)]
pub struct DopBlock {
    pub start_frame: u64,
    /// 交错的 24-bit 左对齐 PCM 采样（高位 8 bit 为 marker，低 16 bit 为 DSD 数据）。
    pub samples: Vec<i32>,
}

/// 将按通道连续排列的 DSD 字节（每通道 `frames * 2` 字节）打包为交错 24-bit 采样。
/// `first_frame` 为绝对 PCM 帧号，用于保持 seek 前后 marker 相位一致。
pub fn pack_dop(
    dsd_by_channel: &[u8],
    channels: usize,
    frames: usize,
    first_frame: u64,
) -> Vec<i32> {
    let mut out = Vec::with_capacity(frames * channels);
    for f in 0..frames {
        let marker = MARKERS[((first_frame + f as u64) % 2) as usize];
        let word = i32::from(marker) << 24;
        for c in 0..channels {
            let base = c * frames * 2;
            let d0 = dsd_by_channel[base + f * 2];
            let d1 = dsd_by_channel[base + f * 2 + 1];
            out.push(word | (i32::from(d0) << 16) | (i32::from(d1) << 8));
        }
    }
    out
}

pub struct DopDecoder {
    stream: DsdStream<File>,
    info: DsdInfo,
    next_frame: u64,
    buf: Vec<u8>,
}

impl DopDecoder {
    pub fn open(path: &Path) -> io::Result<Self> {
        let stream = DsdStream::open(File::open(path)?)?;
        let info = stream.info();
        if !matches!(info.channels, 1 | 2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DoP 仅支持单声道或立体声 DSD",
            ));
        }
        Ok(Self {
            stream,
            info,
            next_frame: 0,
            buf: Vec::new(),
        })
    }

    pub fn info(&self) -> DsdInfo {
        self.info
    }

    pub fn frames(&self) -> u64 {
        self.info.dop_frames()
    }

    pub fn next_frame(&self) -> u64 {
        self.next_frame
    }

    pub fn seek_frame(&mut self, target: u64) -> io::Result<u64> {
        let actual = target.min(self.frames());
        self.stream.seek_bytes(actual * 2)?;
        self.next_frame = actual;
        Ok(actual)
    }

    pub fn read_block(&mut self) -> io::Result<Option<DopBlock>> {
        if self.next_frame >= self.frames() {
            return Ok(None);
        }
        let want = ((self.frames() - self.next_frame) as usize).min(FRAMES_PER_READ);
        let bytes = self.stream.read_bytes(want * 2, &mut self.buf)?;
        let frames = bytes / 2;
        if frames == 0 {
            return Ok(None);
        }
        let samples = pack_dop(
            &self.buf,
            usize::from(self.info.channels),
            frames,
            self.next_frame,
        );
        let start_frame = self.next_frame;
        self.next_frame += frames as u64;
        Ok(Some(DopBlock {
            start_frame,
            samples,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_dop_marker_and_payload() {
        // 2 通道、2 帧：ch0 = [0x69, 0x96, 0xAA, 0x55], ch1 = [0x11, 0x22, 0x33, 0x44]
        let raw = [0x69, 0x96, 0xAA, 0x55, 0x11, 0x22, 0x33, 0x44];
        let packed = pack_dop(&raw, 2, 2, 0);
        let words: Vec<u32> = packed.iter().map(|word| *word as u32).collect();
        assert_eq!(words, vec![0x05_69_96_00, 0x05_11_22_00, 0xFA_AA_55_00, 0xFA_33_44_00]);
        // 从奇数帧开始（seek 后）marker 相位接续
        let odd = pack_dop(&raw, 2, 2, 3);
        assert_eq!(odd[0] as u32, 0xFA_69_96_00);
    }
}
