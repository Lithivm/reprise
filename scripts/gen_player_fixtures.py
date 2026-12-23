"""Generate the P0 playback fixtures. Pass a recent FFmpeg executable."""

import math
import struct
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "crates/reprise-runtime/tests/fixtures/player"
RATE = 48_000
SAMPLES = [-(2**31), -257, -1, 0, 1, 257, 2**31 - 1] * 8
LOSSY_FRAMES = 5_000


def write_wav(path, samples, sample_width):
    with wave.open(str(path), "wb") as wav:
        wav.setparams((1, sample_width, RATE, 0, "NONE", ""))
        wav.writeframes(b"".join(s.to_bytes(sample_width, "little", signed=True) for s in samples))


def write_alac32():
    def chunk(tag, data):
        return tag + struct.pack(">q", len(data)) + data

    # One mono ALAC element in escape mode, followed by the end element.
    bits = "0" * 22 + "1"
    bits += "".join(f"{sample & 0xFFFFFFFF:032b}" for sample in SAMPLES)
    bits += "111"
    bits = bits.ljust((len(bits) + 7) // 8 * 8, "0")
    packet = int(bits, 2).to_bytes(len(bits) // 8, "big")
    description = struct.pack(">d4sIIIII", RATE, b"alac", 4, 0, len(SAMPLES), 1, 0)
    cookie = struct.pack(">IBBBBBBHIII", len(SAMPLES), 0, 32, 40, 10, 14, 1, 255, len(packet), 0, RATE)
    table = struct.pack(">qqii", 1, len(SAMPLES), 0, 0)
    table += bytes(((len(packet) >> 7) | 0x80, len(packet) & 0x7F))
    (OUT / "alac32.caf").write_bytes(
        b"caff\x00\x01\x00\x00"
        + chunk(b"desc", description)
        + chunk(b"kuki", cookie)
        + chunk(b"pakt", table)
        + chunk(b"data", b"\0" * 4 + packet)
    )


def main(ffmpeg):
    OUT.mkdir(parents=True, exist_ok=True)
    write_alac32()
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "source.wav"

        def encode(name, *options):
            subprocess.run(
                [ffmpeg, "-v", "error", "-y", "-i", str(source), *options, str(OUT / name)],
                check=True,
            )

        write_wav(source, SAMPLES, 4)
        encode("flac32.flac", "-c:a", "flac", "-strict", "experimental", "-metadata_header_padding", "0")
        write_wav(source, [round(12_000 * math.sin(index * 0.1)) for index in range(LOSSY_FRAMES)], 2)
        encode("gapless.mp3", "-c:a", "libmp3lame")
        encode("gapless.m4a", "-c:a", "aac")
        encode("opus.ogg", "-c:a", "libopus")


if __name__ == "__main__":
    main(sys.argv[1])
