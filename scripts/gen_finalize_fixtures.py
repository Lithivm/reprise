"""Generate finalize_m4a_file cross-validation fixtures from hiro."""
from __future__ import annotations

import json
import shutil
import struct
import sys
import tempfile
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.media import TrackMetadata  # noqa: E402
from hiro.media_pipeline import finalize_m4a_file  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
DEFRAG = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures" / "defrag"
OUT = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures" / "finalize"


def _box(box_type: bytes, payload: bytes) -> bytes:
    return (8 + len(payload)).to_bytes(4, "big") + box_type + payload


def _full(box_type: bytes, version: int, flags: int, payload: bytes) -> bytes:
    return _box(box_type, ((version << 24) | flags).to_bytes(4, "big") + payload)


def build_hybrid_moof_mfra() -> bytes:
    ftyp = _box(b"ftyp", b"iso6" + (0).to_bytes(4, "big") + b"iso6mp41")
    moov = _box(b"moov", _box(b"mvhd", bytes(100)))
    moof_start_orig = len(ftyp) + len(moov)
    tfhd_payload = bytes([0, 0x00, 0x00, 0x01]) + (1).to_bytes(4, "big") + moof_start_orig.to_bytes(8, "big")
    moof = _box(b"moof", _box(b"traf", _box(b"tfhd", tfhd_payload)))
    mdat = _box(b"mdat", b"DECRYPTED-FRAME")
    tfra_payload = (
        bytes([0, 0, 0, 0])
        + (1).to_bytes(4, "big")
        + (0).to_bytes(4, "big")
        + (1).to_bytes(4, "big")
        + (0).to_bytes(4, "big")
        + moof_start_orig.to_bytes(4, "big")
        + bytes([1, 1, 1])
    )
    mfra = _box(b"mfra", _box(b"tfra", tfra_payload))
    return ftyp + moov + moof + mdat + mfra


def generate(out_dir: Path) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    meta = TrackMetadata(title="Song", artist="Artist", album="Album")
    cases = [
        ("frag_progressive", (DEFRAG / "simple_in.bin").read_bytes(), None, True, True),
        ("frag_progressive_meta", (DEFRAG / "simple_in.bin").read_bytes(), meta, True, True),
        ("frag_progressive_nofast", (DEFRAG / "simple_in.bin").read_bytes(), None, False, True),
        ("nonfast_faststart", (DEFRAG / "simple_nofast_out.bin").read_bytes(), None, True, False),
        ("nonfast_faststart_meta", (DEFRAG / "simple_nofast_out.bin").read_bytes(), meta, True, False),
        ("faststart_meta", (DEFRAG / "simple_out.bin").read_bytes(), meta, True, False),
        ("noop_fast", (DEFRAG / "simple_out.bin").read_bytes(), None, True, False),
        ("noop_nofast", (DEFRAG / "simple_nofast_out.bin").read_bytes(), None, False, False),
        ("moof_mfra", build_hybrid_moof_mfra(), meta, True, False),
    ]
    manifest = {"cases": {}}
    for name, data, metadata, faststart, progressive in cases:
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "in.bin"
            path.write_bytes(data)
            finalize_m4a_file(
                path,
                metadata=metadata,
                faststart=faststart,
                progressive=progressive,
                fsync=False,
            )
            result = path.read_bytes()
        (out_dir / f"{name}_in.bin").write_bytes(data)
        (out_dir / f"{name}_out.bin").write_bytes(result)
        manifest["cases"][name] = {
            "input": f"{name}_in.bin",
            "output": f"{name}_out.bin",
            "metadata": metadata is not None,
            "faststart": faststart,
            "progressive": progressive,
        }
    (out_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return manifest


def main() -> None:
    for stale in OUT.glob("*") if OUT.exists() else []:
        if stale.is_file():
            stale.unlink()
    manifest = generate(OUT)
    print(json.dumps(manifest, indent=2))


if __name__ == "__main__":
    main()
