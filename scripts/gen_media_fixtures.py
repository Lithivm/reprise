"""Generate cbcs/fMP4 cross-validation fixtures from hiro (test-only dev helper)."""
from __future__ import annotations

import json
import struct
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.media import (  # noqa: E402
    decrypt_fragment,
    parse_tenc,
    parse_tenc_entries,
    strip_protection,
)
from hiro.media_pipeline import decrypt_segment  # noqa: E402
from tests._fixtures_mp4 import build_init, build_segment  # noqa: E402


def box(kind: bytes, payload: bytes) -> bytes:
    return (8 + len(payload)).to_bytes(4, "big") + kind + payload


def build_fragment(sizes, ivs, subsamples_per_sample, iv_size):
    tfhd = box(b"tfhd", struct.pack(">II", 0x020000, 1))
    senc_flags = 0x000002 if subsamples_per_sample is not None else 0
    senc_body = bytearray(b"\x00" + senc_flags.to_bytes(3, "big") + len(sizes).to_bytes(4, "big"))
    for index in range(len(sizes)):
        if iv_size > 0:
            senc_body += ivs[index]
        if subsamples_per_sample is not None:
            subs = subsamples_per_sample[index]
            senc_body += len(subs).to_bytes(2, "big")
            for clear, enc in subs:
                senc_body += clear.to_bytes(2, "big") + enc.to_bytes(4, "big")
    senc = box(b"senc", bytes(senc_body))
    flags = b"\x00" + (0x000001 | 0x000200).to_bytes(3, "big")
    placeholder = b"\x00\x00\x00\x00"
    trun_body = flags + len(sizes).to_bytes(4, "big") + placeholder + b"".join(s.to_bytes(4, "big") for s in sizes)
    moof = box(b"moof", box(b"traf", tfhd + box(b"trun", trun_body) + senc))
    offset = (len(moof) + 8).to_bytes(4, "big")
    trun_body = flags + len(sizes).to_bytes(4, "big") + offset + b"".join(s.to_bytes(4, "big") for s in sizes)
    moof = box(b"moof", box(b"traf", tfhd + box(b"trun", trun_body) + senc))
    assert len(moof) + 8 == int.from_bytes(offset, "big")
    mdat_payload = bytes((i * 37 + 11) & 0xFF for i in range(sum(sizes)))
    return moof, box(b"mdat", mdat_payload)


def main() -> None:
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    key = bytes(range(16))
    samples = [
        bytes((i * 7) & 0xFF for i in range(64)),
        bytes((i * 11) & 0xFF for i in range(32)),
    ]
    init = build_init()
    init_video = build_init(video=True)
    segment = build_segment(samples, key)
    tenc = parse_tenc(init)
    entries = parse_tenc_entries(init)
    plain_segment = decrypt_segment(segment, key, entries)
    (out / "init.bin").write_bytes(init)
    (out / "init_video.bin").write_bytes(init_video)
    (out / "segment.bin").write_bytes(segment)
    (out / "segment_plain.bin").write_bytes(plain_segment)
    (out / "init_stripped.bin").write_bytes(strip_protection(init))
    (out / "init_video_stripped.bin").write_bytes(strip_protection(init_video))

    cases = {}
    specs = {
        "pattern_ivs": dict(
            sizes=[48, 33],
            ivs=[bytes([1]) * 16, bytes([2]) * 16],
            subsamples=None,
            iv_size=16,
            crypt=1,
            skip=1,
            constant_iv=b"",
        ),
        "subsample_cbcs": dict(
            sizes=[96],
            ivs=[bytes([3]) * 16],
            subsamples=[[(4, 40), (8, 44)]],
            iv_size=16,
            crypt=1,
            skip=1,
            constant_iv=b"",
        ),
        "constant_iv": dict(
            sizes=[64, 48],
            ivs=[b"", b""],
            subsamples=None,
            iv_size=0,
            crypt=0,
            skip=0,
            constant_iv=bytes(range(16)),
        ),
        "unpatterned_split": dict(
            sizes=[32],
            ivs=[bytes([5]) * 16],
            subsamples=[[(0, 8), (0, 24)]],
            iv_size=16,
            crypt=0,
            skip=0,
            constant_iv=b"",
        ),
        "mixed_subsample": dict(
            sizes=[80, 48],
            ivs=[bytes([7]) * 16, bytes([8]) * 16],
            subsamples=[[(16, 64)], [(0, 48)]],
            iv_size=16,
            crypt=1,
            skip=1,
            constant_iv=b"",
        ),
    }
    for name, spec in specs.items():
        moof, mdat_box = build_fragment(spec["sizes"], spec["ivs"], spec["subsamples"], spec["iv_size"])
        mdat_payload = mdat_box[8:]
        tenc_dict = {
            "iv_size": spec["iv_size"],
            "crypt_byte_block": spec["crypt"],
            "skip_byte_block": spec["skip"],
            "constant_iv": spec["constant_iv"],
        }
        expected = decrypt_fragment(moof, mdat_payload, key=key, tenc=tenc_dict)
        (out / f"frag_{name}_moof.bin").write_bytes(moof)
        (out / f"frag_{name}_mdat.bin").write_bytes(mdat_payload)
        (out / f"frag_{name}_expected.bin").write_bytes(expected)
        cases[name] = {
            "iv_size": spec["iv_size"],
            "crypt": spec["crypt"],
            "skip": spec["skip"],
            "constant_iv": spec["constant_iv"].hex(),
            "expected_len": len(expected),
        }
    (out / "frag_manifest.json").write_text(json.dumps(cases, indent=2), encoding="utf-8")
    def hexify(item):
        if isinstance(item, bytes):
            return item.hex()
        if isinstance(item, dict):
            return {k: hexify(v) for k, v in item.items()}
        return item

    summary = {
        "tenc": hexify(tenc),
        "entries": hexify({str(k): v for k, v in entries.items()}),
        "key": key.hex(),
        "plain_segment_len": len(plain_segment),
        "plain_tail": plain_segment[-96:].hex(),
    }
    (out / "media_manifest.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print("wrote media fixtures to", out)


if __name__ == "__main__":
    main()
