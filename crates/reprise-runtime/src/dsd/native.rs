//! Native DSD 直通块读取（A3）：输出与 `DsdStream` 一致的 MSB-first、1=+1
//! 每通道连续字节流，仅经 ASIO 2.2 DSD extension 输出，不做 DoP 打包或 PCM 处理。

use std::fs::File;
use std::io;
use std::path::Path;

use super::container::{DsdInfo, DsdStream};

const FRAMES_PER_READ: usize = 4096;

#[derive(Clone, Debug)]
pub struct NativeDsdBlock {
    /// 起始 DSD 字节位置（每通道字节计数，即播放器的帧单位）。
    pub start_frame: u64,
    /// 每通道字节数。
    pub frames: usize,
    /// 按通道连续排列的 DSD 字节（ch0[0..frames], ch1[0..frames], ...）。
    pub bytes: Vec<u8>,
}

pub struct NativeDsdDecoder {
    stream: DsdStream<File>,
    info: DsdInfo,
    next_frame: u64,
    buf: Vec<u8>,
}

impl NativeDsdDecoder {
    pub fn open(path: &Path) -> io::Result<Self> {
        let stream = DsdStream::open(File::open(path)?)?;
        let info = stream.info();
        if !matches!(info.channels, 1 | 2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Native DSD 仅支持单声道或立体声 DSD",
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
        self.info.bytes_per_channel()
    }

    pub fn next_frame(&self) -> u64 {
        self.next_frame
    }

    pub fn seek_frame(&mut self, target: u64) -> io::Result<u64> {
        let actual = target.min(self.frames());
        self.stream.seek_bytes(actual)?;
        self.next_frame = actual;
        Ok(actual)
    }

    pub fn read_block(&mut self) -> io::Result<Option<NativeDsdBlock>> {
        if self.next_frame >= self.frames() {
            return Ok(None);
        }
        let want = ((self.frames() - self.next_frame) as usize).min(FRAMES_PER_READ);
        let frames = self.stream.read_bytes(want, &mut self.buf)?;
        if frames == 0 {
            return Ok(None);
        }
        let start_frame = self.next_frame;
        self.next_frame += frames as u64;
        Ok(Some(NativeDsdBlock {
            start_frame,
            frames,
            bytes: self.buf.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_native_bytes_per_channel_without_dop_packing() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dsd/dsf64.dsf");
        if !path.exists() {
            return;
        }
        let mut decoder = NativeDsdDecoder::open(&path).unwrap();
        let block = decoder.read_block().unwrap().unwrap();
        let channels = usize::from(decoder.info().channels);
        assert_eq!(block.bytes.len(), block.frames * channels);
        assert_eq!(block.start_frame, 0);
    }
}
