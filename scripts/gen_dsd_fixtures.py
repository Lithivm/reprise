#!/usr/bin/env python3
"""生成 DSD 容器测试向量（DSF 1.01 / DSDIFF，对照 dsd2pcm 0.3.5 行为）。

仅用于生成入库的 Rust 测试 fixture，运行时不依赖 Python。
- DSF：小端，'DSD ' + 'fmt ' + 'data'，bits_per_sample=1 时字节内为 LSB-first，
  音频数据按 block_size 分块交错；ID3v2 位于 metadata_offset。
- DFF：大端，'FRM8'/'DSD ' + 'PROP'/'SNDR' + 'DSD ' 音频块（按通道交错，MSB-first）
  + 可选 'ID3 ' 块。
"""

from pathlib import Path
import struct

OUT = Path(__file__).resolve().parent.parent / "crates/reprise-runtime/tests/fixtures/dsd"
BLOCK = 4096
CHANNELS = 2
BYTES_PER_CH = 1024  # 8192 DSD bits/通道，DSD64 约 2.9 ms
IDLE = 0x69


def id3v23(title: str, artist: str, album: str) -> bytes:
    def frame(fid: str, text: str) -> bytes:
        body = b"\x00" + text.encode("latin-1")
        return fid.encode("ascii") + struct.pack(">I", len(body)) + b"\x00\x00" + body

    frames = frame("TIT2", title) + frame("TPE1", artist) + frame("TALB", album)
    size = len(frames)
    sync = bytes([(size >> 21) & 0x7F, (size >> 14) & 0x7F, (size >> 7) & 0x7F, size & 0x7F])
    return b"ID3\x03\x00\x00" + sync + frames


def normalized_patterns() -> tuple[bytes, bytes]:
    """规范化（MSB-first，1=+1）的双声道图样，便于逐字节对照。"""
    ch0 = bytes((IDLE if i % 2 == 0 else 0x96) for i in range(BYTES_PER_CH))
    ch1 = bytes((0xAA if i % 2 == 0 else 0x55) for i in range(BYTES_PER_CH))
    return ch0, ch1


def pad_odd(data: bytes) -> bytes:
    return data + (b"\x00" if len(data) % 2 else b"")


def make_dsf(path: Path, rate: int, tag: bytes | None, truncate: bool = False) -> None:
    ch0, ch1 = normalized_patterns()
    # DSF bits_per_sample=1 的字节内为 LSB-first；写出前反转每一位。
    reverse = lambda b: int(f"{b:08b}"[::-1], 2)
    file_ch0 = bytes(reverse(b) for b in ch0)
    file_ch1 = bytes(reverse(b) for b in ch1)
    # DSF 数据区按 block_size 对齐，填充字节为文件位序的 idle (0x69.reverse_bits()=0x96)。
    pad_len = BLOCK - BYTES_PER_CH % BLOCK
    pad = bytes(reverse(IDLE) for _ in range(pad_len))
    file_ch0 += pad
    file_ch1 += pad
    # 按 block_size 分块交错：block0_ch0, block0_ch1, ...
    audio = b"".join(
        file_ch0[start : start + BLOCK] + file_ch1[start : start + BLOCK]
        for start in range(0, len(file_ch0), BLOCK)
    )
    if truncate:
        audio = audio[: len(audio) - 8]
    data_chunk = b"data" + struct.pack("<Q", 12 + len(audio)) + audio
    data_start = 28 + 52 + 12
    meta_ptr = data_start + len(audio) if tag else 0
    file_size = data_start + len(audio) + (len(tag) if tag else 0)
    header = b"DSD " + struct.pack("<QQQ", 28, file_size, meta_ptr)
    fmt = (
        b"fmt "
        + struct.pack("<Q", 52)
        + struct.pack("<IIIIIIQII", 1, 0, 3, CHANNELS, rate, 1, BYTES_PER_CH * 8, BLOCK, 0)
    )
    path.write_bytes(header + fmt + data_chunk + (tag or b""))


def make_dff(path: Path, rate: int, tag: bytes | None) -> None:
    ch0, ch1 = normalized_patterns()
    audio = b"".join(bytes((a, b)) for a, b in zip(ch0, ch1))
    fs = b"FS  " + struct.pack(">I", 4) + struct.pack(">I", rate)
    chnl = b"CHNL" + struct.pack(">I", 2 + 4 * CHANNELS) + struct.pack(">H", CHANNELS) + struct.pack(">II", 2, 1)
    cmpr = b"CMPR" + struct.pack(">I", 4) + b"DSD "
    dsdi = b"DSDI" + struct.pack(">I", 8) + struct.pack(">II", 1, BYTES_PER_CH * 8)
    prop_body = b"SNDR" + fs + chnl + cmpr + dsdi
    prop = b"PROP" + struct.pack(">I", len(prop_body)) + pad_odd(prop_body)
    audio_chunk = b"DSD " + struct.pack(">I", len(audio)) + pad_odd(audio)
    id3_chunk = (b"ID3 " + struct.pack(">I", len(tag)) + pad_odd(tag)) if tag else b""
    form_body = b"DSD " + prop + audio_chunk + id3_chunk
    path.write_bytes(b"FRM8" + struct.pack(">I", len(form_body)) + form_body)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    tag = id3v23("DSD Pattern", "DSD Artist", "DSD Album")
    ch0, ch1 = normalized_patterns()
    make_dsf(OUT / "dsf64.dsf", 44_100 * 64, tag)
    make_dsf(OUT / "dsf128.dsf", 44_100 * 128, None)
    make_dsf(OUT / "dsf_truncated.dsf", 44_100 * 64, None, truncate=True)
    make_dff(OUT / "dff64.dff", 44_100 * 64, tag)
    make_dff(OUT / "dff_no_id3.dff", 48_000 * 64, None)
    (OUT / "expected_ch0.bin").write_bytes(ch0)
    (OUT / "expected_ch1.bin").write_bytes(ch1)
    print(f"generated fixtures in {OUT}")


if __name__ == "__main__":
    main()
