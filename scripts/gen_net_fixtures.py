"""Generate streaming-pipeline fixtures from hiro."""
from __future__ import annotations

import hashlib
import plistlib
import shutil
import sys
import tempfile
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.media import TrackMetadata  # noqa: E402
from hiro.media_pipeline import write_plaintext_stream  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures"
OUT = ROOT / "crates" / "reprise-net" / "tests" / "fixtures"


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for name in ("init.bin", "init_stripped.bin", "segment.bin", "segment_plain.bin"):
        shutil.copyfile(SRC / name, OUT / name)
    init = (SRC / "init.bin").read_bytes()
    segment = (SRC / "segment.bin").read_bytes()
    key = bytes(range(16))
    meta = TrackMetadata(title="Song", artist="Artist", album="Album")
    cases = {
        "stream_single_expected.bin": dict(segments=[segment]),
        "stream_two_expected.bin": dict(segments=[segment, segment]),
        "stream_meta_faststart_expected.bin": dict(
            segments=[segment], metadata=meta, faststart=True
        ),
    }
    for name, kwargs in cases.items():
        with tempfile.TemporaryDirectory() as td:
            target = Path(td) / "out.m4a"
            segments = kwargs.pop("segments")
            write_plaintext_stream(target, init, iter(segments), key, fsync=False, **kwargs)
            shutil.copyfile(target, OUT / name)
    mp4_src = SRC / "mp4"
    for name in (
        "classic_enc.bin",
        "classic_dec.bin",
        "classic_co64_enc.bin",
        "classic_co64_dec.bin",
        "classic_nopatch_dec.bin",
    ):
        shutil.copyfile(mp4_src / name, OUT / name)
    write_dispatch_samples()
    print("wrote", sorted(p.name for p in OUT.iterdir()))


def _fake_sinf2(iv16: bytes, sinf_iv: bytes, sinf_body: bytes) -> bytes:
    prefix = bytearray(64)
    prefix += b"\x04\x10" + iv16 + b"\x00" * 16
    block = b"\x04\x82\x01\x5c" + b"\x00\x00\x00\x25\x00\x00\x00\x00\x05\x00\x00\x02" + sinf_iv + sinf_body
    return bytes(prefix) + block + b"\x00" * 64


def write_dispatch_samples() -> None:
    sinf_v = _fake_sinf2(bytes(16), bytes(16), bytes(320))
    sinf_a = _fake_sinf2(bytes(range(16)), bytes(16), bytes(320))
    chunk_payload = b"ABCD" * 50
    dispatch = {
        "status": 0,
        "songList": [
            {
                "songId": 1718892420,
                "assets": [
                    {
                        "flavor": "SDMV",
                        "URL": "https://cdn.example.invalid/sdmv.m4v",
                        "file-size": 1000,
                        "metadata": {"fileExtension": "m4v", "kind": "music-video", "itemName": "Demo MV"},
                        "sinfs": [{"id": 1, "sinf2": sinf_v}, {"id": 2, "sinf2": sinf_a}],
                    },
                    {
                        "flavor": "1080p",
                        "URL": "https://cdn.example.invalid/1080p.m4v",
                        "file-size": 4000,
                        "md5": hashlib.md5(chunk_payload).hexdigest().upper(),
                        "chunks": {
                            "chunkSize": 100,
                            "hashes": [
                                hashlib.md5(chunk_payload[:100]).hexdigest(),
                                hashlib.md5(chunk_payload[100:200]).hexdigest(),
                            ],
                        },
                        "metadata": {"fileExtension": "m4v", "kind": "music-video", "itemName": "Demo MV"},
                        "sinfs": [{"id": 1, "sinf2": sinf_v}, {"id": 2, "sinf2": sinf_a}],
                    },
                    {
                        "flavor": "hdmv",
                        "URL": "https://cdn.example.invalid/720p.m4v",
                        "file-size": 2500,
                        "metadata": {"fileExtension": "m4v", "kind": "music-video", "itemName": "Demo MV"},
                        "sinfs": [{"id": 1, "sinf2": sinf_v}, {"id": 2, "sinf2": sinf_a}],
                    },
                    {
                        "flavor": "broken",
                        "URL": "",
                        "sinfs": [{"id": 1, "sinf2": sinf_v}],
                    },
                    {
                        "flavor": "nosinf2",
                        "URL": "https://cdn.example.invalid/nosinf.m4v",
                        "sinfs": [{"id": 1}],
                    },
                ],
            }
        ],
    }
    (OUT / "dispatch_sample.plist").write_bytes(plistlib.dumps(dispatch, fmt=plistlib.FMT_XML))
    (OUT / "dispatch_sample_binary.plist").write_bytes(plistlib.dumps(dispatch, fmt=plistlib.FMT_BINARY))


if __name__ == "__main__":
    main()
