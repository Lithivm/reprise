"""Generate fragmented->progressive defrag cross-validation fixtures from hiro."""
from __future__ import annotations

import json
import struct
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.defrag import FASTSTART_FREE_PADDING_BYTES, defragment_bytes  # noqa: E402
from hiro.media import TrackMetadata  # noqa: E402


def _box(box_type: bytes, payload: bytes) -> bytes:
    return (8 + len(payload)).to_bytes(4, "big") + box_type + payload


def _full(box_type: bytes, version: int, flags: int, payload: bytes) -> bytes:
    return _box(box_type, ((version << 24) | flags).to_bytes(4, "big") + payload)


def build_init(track_id: int = 1, timescale: int = 48000, handler: bytes = b"soun", codec: bytes = b"mp4a") -> bytes:
    mvhd = _full(b"mvhd", 0, 0, struct.pack(">IIII", 0, 0, timescale, 0) + bytes(80))
    tkhd = _full(b"tkhd", 0, 0, struct.pack(">IIIII", 0, 0, track_id, 0, 0) + bytes(60))
    mdhd = _full(b"mdhd", 0, 0, struct.pack(">IIII", 0, 0, timescale, 0) + bytes(4))
    hdlr = _full(b"hdlr", 0, 0, bytes(4) + handler + bytes(12))
    sample_entry = _box(codec, bytes(8))
    stsd = _full(b"stsd", 0, 0, struct.pack(">I", 1) + sample_entry)
    stts = _full(b"stts", 0, 0, struct.pack(">I", 0))
    stsc = _full(b"stsc", 0, 0, struct.pack(">I", 0))
    stsz = _full(b"stsz", 0, 0, struct.pack(">II", 0, 0))
    stco = _full(b"stco", 0, 0, struct.pack(">I", 0))
    stbl = _box(b"stbl", stsd + stts + stsc + stsz + stco)
    minf = _box(b"minf", stbl)
    mdia = _box(b"mdia", mdhd + hdlr + minf)
    trak = _box(b"trak", tkhd + mdia)
    trex = _full(b"trex", 0, 0, struct.pack(">IIIII", track_id, 1, 0, 0, 0))
    moov = _box(b"moov", mvhd + trak + _box(b"mvex", trex))
    ftyp = _box(b"ftyp", b"iso6" + bytes(4) + b"iso6mp41")
    return ftyp + moov


def build_fragment(track_id: int, samples: list, tfdt: int = 0) -> bytes:
    tfhd = _box(b"tfhd", struct.pack(">II", 0x020000, track_id))
    tfdt_box = _full(b"tfdt", 1, 0, struct.pack(">Q", tfdt))

    def make_trun(data_offset: int) -> bytes:
        body = struct.pack(">IIi", 0x000301, len(samples), data_offset)
        for data, duration in samples:
            body += struct.pack(">II", duration, len(data))
        return _box(b"trun", body)

    placeholder = _box(b"moof", _box(b"traf", tfhd + tfdt_box + make_trun(0)))
    moof = _box(b"moof", _box(b"traf", tfhd + tfdt_box + make_trun(len(placeholder) + 8)))
    mdat = _box(b"mdat", b"".join(data for data, _duration in samples))
    return moof + mdat


def build_alac_case() -> bytes:
    cookie = struct.pack(">IBBBBBBHIII", 4096, 0, 24, 40, 10, 14, 2, 255, 16384, 4608000, 192000)
    alac_child = _full(b"alac", 0, 0, cookie)
    stray_free = _box(b"free", b"X" * 32)
    ase_hdr = bytes(6) + struct.pack(">H", 1) + bytes(8) + struct.pack(">HH", 2, 16) + bytes(4) + struct.pack(">HH", 1, 0)
    entry = _box(b"alac", ase_hdr + alac_child + stray_free)
    stsd = _full(b"stsd", 0, 0, struct.pack(">I", 2) + entry + entry)
    seig_sbgp = _full(b"sbgp", 0, 0, b"seig" + struct.pack(">I", 0))
    seig_sgpd = _full(b"sgpd", 1, 0, b"seig" + struct.pack(">II", 0, 0))
    roll_sgpd = _full(b"sgpd", 1, 0, b"roll" + struct.pack(">IIh", 2, 1, -1))
    stbl = _box(
        b"stbl",
        stsd
        + _full(b"stts", 0, 0, struct.pack(">I", 0))
        + _full(b"stsc", 0, 0, struct.pack(">I", 0))
        + _full(b"stsz", 0, 0, struct.pack(">II", 0, 0))
        + _full(b"stco", 0, 0, struct.pack(">I", 0))
        + seig_sbgp
        + seig_sgpd
        + roll_sgpd,
    )
    mvhd = _full(b"mvhd", 0, 0, struct.pack(">IIII", 0, 0, 192000, 0) + bytes(80))
    tkhd = _full(b"tkhd", 0, 1, struct.pack(">IIIII", 0, 0, 1, 0, 0) + bytes(60))
    mdhd = _full(b"mdhd", 0, 0, struct.pack(">IIII", 0, 0, 192000, 0) + bytes(4))
    hdlr = _full(b"hdlr", 0, 0, bytes(4) + b"soun" + bytes(12))
    trak = _box(b"trak", tkhd + _box(b"mdia", mdhd + hdlr + _box(b"minf", stbl)))
    trex = _full(b"trex", 0, 0, struct.pack(">IIIII", 1, 1, 0, 0, 0))
    init = _box(b"ftyp", b"iso5" + struct.pack(">I", 1) + b"isomiso5hlsfcmfc") + _box(b"moov", mvhd + trak + _box(b"mvex", trex))
    tfhd = _box(b"tfhd", struct.pack(">III", 0x020002, 1, 2))
    trun_body = struct.pack(">IIiII", 0x000301, 1, 0, 4096, 8)
    placeholder = _box(b"moof", _box(b"traf", tfhd + _box(b"trun", trun_body)))
    trun = _box(b"trun", struct.pack(">IIiII", 0x000301, 1, len(placeholder) + 8, 4096, 8))
    frag = _box(b"moof", _box(b"traf", tfhd + trun)) + _box(b"mdat", b"ABCDEFGH")
    return init + frag


def build_video_desc_case() -> bytes:
    v1 = _box(b"avc1", bytes(78) + _box(b"avcC", b"\x01\x64"))
    v2 = _box(b"hvc1", bytes(78) + _box(b"hvcC", b"\x01\x01"))
    stsd_v = _full(b"stsd", 0, 0, struct.pack(">I", 2) + v1 + v2)
    mvhd = _full(b"mvhd", 0, 0, struct.pack(">IIII", 0, 0, 90000, 0) + bytes(80))
    tkhd = _full(b"tkhd", 0, 1, struct.pack(">IIIII", 0, 0, 1, 0, 0) + bytes(60))
    mdhd = _full(b"mdhd", 0, 0, struct.pack(">IIII", 0, 0, 90000, 0) + bytes(4))
    hdlr = _full(b"hdlr", 0, 0, bytes(4) + b"vide" + bytes(12))
    stbl = _box(
        b"stbl",
        stsd_v
        + _full(b"stts", 0, 0, struct.pack(">I", 0))
        + _full(b"stsc", 0, 0, struct.pack(">I", 0))
        + _full(b"stsz", 0, 0, struct.pack(">II", 0, 0))
        + _full(b"stco", 0, 0, struct.pack(">I", 0)),
    )
    trak = _box(b"trak", tkhd + _box(b"mdia", mdhd + hdlr + _box(b"minf", stbl)))
    trex = _full(b"trex", 0, 0, struct.pack(">IIIII", 1, 2, 1024, 0, 0))
    init = _box(b"ftyp", b"iso6" + bytes(4) + b"iso6mp41") + _box(b"moov", mvhd + trak + _box(b"mvex", trex))
    return init + build_fragment(1, [(b"abcd", 1024)])


def build_edts_case() -> bytes:
    base = build_init(timescale=48000)
    # Inject an edts/elst (entry: seg_dur=0, media_time=100, rate 1.0) after tkhd.
    elst = _full(b"elst", 0, 0, struct.pack(">I", 1) + struct.pack(">IiHH", 0, 100, 1, 0))
    edts = _box(b"edts", elst)
    tkhd_start = base.index(b"tkhd") - 4
    tkhd_size = int.from_bytes(base[tkhd_start:tkhd_start + 4], "big")
    insert_at = tkhd_start + tkhd_size
    patched = bytearray(base[:insert_at] + edts + base[insert_at:])
    for kind in (b"moov", b"trak"):
        box_start = base.index(kind) - 4
        size = int.from_bytes(patched[box_start:box_start + 4], "big")
        patched[box_start:box_start + 4] = (size + len(edts)).to_bytes(4, "big")
    patched_init = bytes(patched)
    # moov grows by edts length, so rebuild a fragment whose moof offset fields are self-consistent.
    return patched_init + build_fragment(1, [(bytes([9, 8, 7]), 1024), (bytes([6, 5]), 1024)], tfdt=2048)


def build_multitrack_case() -> bytes:
    # Two tracks in one moov: audio(1) + video(2). Fragments carry one traf per track.
    def trak(track_id: int, handler: bytes, codec: bytes, timescale: int) -> bytes:
        tkhd = _full(b"tkhd", 0, 1, struct.pack(">IIIII", 0, 0, track_id, 0, 0) + bytes(60))
        mdhd = _full(b"mdhd", 0, 0, struct.pack(">IIII", 0, 0, timescale, 0) + bytes(4))
        hdlr = _full(b"hdlr", 0, 0, bytes(4) + handler + bytes(12))
        entry = _box(codec, bytes(8))
        stsd = _full(b"stsd", 0, 0, struct.pack(">I", 1) + entry)
        stbl = _box(
            b"stbl",
            stsd
            + _full(b"stts", 0, 0, struct.pack(">I", 0))
            + _full(b"stsc", 0, 0, struct.pack(">I", 0))
            + _full(b"stsz", 0, 0, struct.pack(">II", 0, 0))
            + _full(b"stco", 0, 0, struct.pack(">I", 0)),
        )
        return _box(b"trak", tkhd + _box(b"mdia", mdhd + hdlr + _box(b"minf", stbl)))

    mvhd = _full(b"mvhd", 0, 0, struct.pack(">IIII", 0, 0, 1000, 0) + bytes(80))
    traks = trak(1, b"soun", b"mp4a", 48000) + trak(2, b"vide", b"avc1", 90000)
    trex = _full(b"trex", 0, 0, struct.pack(">IIIII", 1, 1, 0, 0, 0)) + _full(
        b"trex", 0, 0, struct.pack(">IIIII", 2, 1, 0, 0, 0)
    )
    init = _box(b"ftyp", b"iso6" + bytes(4) + b"iso6mp41") + _box(b"moov", mvhd + traks + _box(b"mvex", trex))

    def traf(track_id: int, samples: list, data_offset: int) -> bytes:
        tfhd = _box(b"tfhd", struct.pack(">II", 0x020000, track_id))
        body = struct.pack(">IIi", 0x000301, len(samples), data_offset)
        for data, duration in samples:
            body += struct.pack(">II", duration, len(data))
        return _box(b"traf", tfhd + _box(b"trun", body))

    a_samples = [(bytes([1, 2, 3, 4]), 1024), (bytes([5, 6]), 1024)]
    v_samples = [(bytes([7, 8, 9, 10, 11]), 3000)]
    # Two trafs share the mdat: first traf data starts at moof+8, second after audio payload.
    placeholder = _box(b"moof", traf(1, a_samples, 0) + traf(2, v_samples, 0))
    moof_len = len(placeholder)
    audio_len = sum(len(d) for d, _ in a_samples)
    traf1 = traf(1, a_samples, moof_len + 8)
    traf2 = traf(2, v_samples, moof_len + 8 + audio_len)
    moof = _box(b"moof", traf1 + traf2)
    assert len(moof) == moof_len
    mdat = _box(b"mdat", b"".join(d for d, _ in a_samples) + b"".join(d for d, _ in v_samples))
    return init + moof + mdat


def main() -> None:
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    manifest: dict = {}

    samples_a = [(bytes([1, 2, 3, 4]), 1024), (bytes([5, 6, 7, 8, 9]), 1024)]
    samples_b = [(bytes([10, 11]), 1024)]
    simple = build_init() + build_fragment(1, samples_a, tfdt=0) + build_fragment(1, samples_b, tfdt=2048)

    cases = {
        "simple": simple,
        "alac": build_alac_case(),
        "video_desc": build_video_desc_case(),
        "edts": build_edts_case(),
        "multitrack": build_multitrack_case(),
    }
    meta = TrackMetadata(title="Song", artist="Artist", album="Album")

    for name, data in cases.items():
        (out / f"{name}_in.bin").write_bytes(data)
        out_bytes = defragment_bytes(data)
        (out / f"{name}_out.bin").write_bytes(out_bytes)
        (out / f"{name}_meta_out.bin").write_bytes(defragment_bytes(data, metadata=meta))
        (out / f"{name}_nofast_out.bin").write_bytes(defragment_bytes(data, faststart=False))
        (out / f"{name}_nopad_out.bin").write_bytes(
            defragment_bytes(data, faststart=True, free_padding=0)
        )
        manifest[name] = {"samples": sum(len(s) for s in samples_a + samples_b)}

    manifest["constants"] = {
        "faststart_free_padding_bytes": FASTSTART_FREE_PADDING_BYTES,
        "simple_output_len": len(defragment_bytes(simple)),
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print("wrote defrag fixtures to", out)


if __name__ == "__main__":
    main()
