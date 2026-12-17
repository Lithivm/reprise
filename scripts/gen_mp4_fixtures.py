"""Generate MP4 tagging / faststart / Classic-decrypt cross-validation fixtures from hiro."""
from __future__ import annotations

import json
import struct
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro.media import (  # noqa: E402
    TrackMetadata,
    _find_raw_box,
    _iter_raw_boxes,
    _pack_box,
    _patch_moov_chunk_offsets,
    build_ilst_box,
    build_meta_box,
    decrypt_classic_mp4,
    list_classic_track_handlers,
    list_classic_track_samples,
    patch_classic_codec_boxes,
    patch_mfra_offsets,
    patch_moof_base_offsets,
    upsert_moov_metadata,
)
from hiro.media import is_faststart_boxes  # noqa: E402
from tests._fixtures_mp4 import (  # noqa: E402
    build_classic_mp4,
    remux_mp4_bytes,
)

FAKE_JPEG = b"\xff\xd8\xff\xe0\x00\x10JFIF" + bytes(8) + b"\xff\xd9"
FAKE_PNG = b"\x89PNG\r\n\x1a\n" + bytes(8) + b"IEND"


def box(kind: bytes, payload: bytes) -> bytes:
    return (8 + len(payload)).to_bytes(4, "big") + kind + payload


def full_metadata() -> TrackMetadata:
    return TrackMetadata(
        title="  Test Title  ",
        artist="Test Artist",
        album="Test Album",
        album_artist="Album Artist",
        track_number=3,
        track_total=12,
        disc_number=2,
        disc_total=3,
        year="2019",
        release_date="2019-05-17T07:00:00Z",
        genre="Pop",
        composer="Composer Name",
        lyrics="\nLine one\r\nLine two\n",
        artwork=FAKE_JPEG,
        artwork_mime="image/jpeg",
        sort_title="Sort Title",
        sort_artist="Sort Artist",
        sort_album="Sort Album",
        sort_album_artist="Sort Album Artist",
        sort_composer="Sort Composer",
        copyright="(C) 2019 Label",
        publisher="Publisher",
        purchase_date="2019-05-18T00:00:00Z",
        track_title="Track Title",
        comment="A comment",
        performer="Performer",
        release_time="2019-05-17T07:00:00Z",
        upc="012345678905",
        isrc="USABC1234567",
        artists=("First Artist", " Second Artist ", ""),
        album_artists=("A1", "A2", "A3"),
        compilation=True,
        rating=4,
        catalog_id=3_000_000_000,
        playlist_id=9_000_000_000,
        artist_id=0,
        composer_id=5,
        genre_id=21,
        storefront_id=143444,
    )


def png_metadata() -> TrackMetadata:
    return TrackMetadata(title="PNG Cover", artwork=FAKE_PNG, artwork_mime="")


def extract_top(data: bytes, kind: bytes) -> bytes:
    for b_type, start, _payload, end in _iter_raw_boxes(data):
        if b_type == kind:
            return data[start:end]
    raise ValueError(f"no top-level {kind!r}")


def write(path: Path, data: bytes) -> None:
    path.write_bytes(data)


def main() -> None:
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    manifest: dict = {}

    md = full_metadata()
    md_png = png_metadata()
    write(out / "md_full_ilst.bin", build_ilst_box(md))
    write(out / "md_full_meta_pad64.bin", build_meta_box(md, 64))
    write(out / "md_png_ilst.bin", build_ilst_box(md_png))
    write(out / "md_empty_ilst.bin", build_ilst_box(TrackMetadata()))
    write(out / "md_png_meta.bin", build_meta_box(md_png, 0))

    classic_audio_samples = [
        bytes((i * 7 + 1) & 0xFF for i in range(48)),
        bytes((i * 3 + 5) & 0xFF for i in range(37)),
        bytes((i * 5) & 0xFF for i in range(16)),
    ]
    classic_video_samples = [
        bytes((i * 11 + 3) & 0xFF for i in range(600)),
        bytes((i * 13 + 7) & 0xFF for i in range(100)),
    ]
    classic_subtitle_samples = [
        bytes((i * 17) & 0xFF for i in range(40)),
        bytes((i * 19) & 0xFF for i in range(20)),
    ]
    key_a = bytes(range(16))
    iv_a = bytes((0xA0 + i) & 0xFF for i in range(16))
    key_v = bytes((16 + i) & 0xFF for i in range(16))
    iv_v = bytes((0xB0 + i) & 0xFF for i in range(16))
    key_s = bytes((32 + i) & 0xFF for i in range(16))
    iv_s = bytes((0xC0 + i) & 0xFF for i in range(16))
    classic_kwargs = dict(
        audio_samples=classic_audio_samples,
        audio_key=key_a,
        audio_iv=iv_a,
        video_samples=classic_video_samples,
        video_key=key_v,
        video_iv=iv_v,
        subtitle_samples=classic_subtitle_samples,
        subtitle_key=key_s,
        subtitle_iv=iv_s,
    )
    classic_enc = build_classic_mp4(**classic_kwargs)
    keys = {
        "audio": (key_a, iv_a),
        "video": (key_v, iv_v),
        "subtitle": (key_s, iv_s),
    }
    classic_dec, stats = decrypt_classic_mp4(classic_enc, keys)
    write(out / "classic_enc.bin", classic_enc)
    write(out / "classic_dec.bin", classic_dec)

    classic_co64_enc = build_classic_mp4(use_co64=True, **classic_kwargs)
    classic_co64_dec, stats_co64 = decrypt_classic_mp4(classic_co64_enc, keys)
    write(out / "classic_co64_enc.bin", classic_co64_enc)
    write(out / "classic_co64_dec.bin", classic_co64_dec)

    classic_no_patch, stats_no_patch = decrypt_classic_mp4(
        classic_enc, keys, patch_boxes=False
    )
    write(out / "classic_nopatch_dec.bin", classic_no_patch)

    audio_only_dec, stats_audio_only = decrypt_classic_mp4(
        classic_enc, {"audio": (key_a, iv_a)}
    )
    write(out / "classic_audio_only_dec.bin", audio_only_dec)

    manifest["classic"] = {
        "handlers": [h.decode("latin-1") for h in list_classic_track_handlers(classic_enc)],
        "samples": {
            "soun": list_classic_track_samples(classic_enc, b"soun"),
            "vide": list_classic_track_samples(classic_enc, b"vide"),
            "clcp": list_classic_track_samples(classic_enc, b"clcp"),
        },
        "keys": {
            name: {"key": k.hex(), "iv": iv.hex()} for name, (k, iv) in keys.items()
        },
        "stats": stats,
        "stats_co64": stats_co64,
        "stats_no_patch": stats_no_patch,
        "stats_audio_only": stats_audio_only,
    }

    moov = extract_top(classic_enc, b"moov")
    write(out / "moov_in.bin", moov)
    write(out / "md_upsert_moov.bin", upsert_moov_metadata(moov, md, 0))
    write(out / "md_upsert_moov_pad32.bin", upsert_moov_metadata(moov, md, 32))
    old_meta = build_meta_box(png_metadata(), 0)
    moov_with_udta = box(b"moov", box(b"udta", old_meta + box(b"free", bytes(3))))
    write(out / "md_upsert_existing_udta.bin", upsert_moov_metadata(moov_with_udta, md, 0))

    ftyp = extract_top(classic_enc, b"ftyp")
    mdat = extract_top(classic_enc, b"mdat")
    mdat_first = ftyp + mdat + moov
    write(out / "remux_mdatfirst_in.bin", mdat_first)
    write(
        out / "remux_mdatfirst_faststart.bin",
        remux_mp4_bytes(mdat_first, faststart=True),
    )
    write(
        out / "remux_mdatfirst_meta.bin",
        remux_mp4_bytes(mdat_first, metadata=md, faststart=False),
    )
    write(
        out / "remux_mdatfirst_meta_faststart.bin",
        remux_mp4_bytes(mdat_first, metadata=md, faststart=True),
    )
    moov_first = ftyp + moov + mdat
    write(out / "remux_moovfirst_in.bin", moov_first)
    write(
        out / "remux_moovfirst_meta.bin",
        remux_mp4_bytes(moov_first, metadata=md, faststart=False),
    )
    manifest["remux"] = {
        "mdatfirst_is_faststart": is_faststart_boxes(
            [b[0] for b in _iter_raw_boxes(mdat_first)]
        ),
        "mdatfirst_out_is_faststart": is_faststart_boxes(
            [
                b[0]
                for b in _iter_raw_boxes(remux_mp4_bytes(mdat_first, faststart=True))
            ]
        ),
    }

    offsets_map = [(0, 500, 0x1_0000_0000)]
    stco_payload = (0).to_bytes(4, "big") + (2).to_bytes(4, "big")
    stco_payload += (100).to_bytes(4, "big") + (200).to_bytes(4, "big")
    stco_moov = box(
        b"moov",
        box(
            b"trak",
            box(b"mdia", box(b"minf", box(b"stbl", box(b"stco", stco_payload)))),
        ),
    )
    write(out / "patch_stco_in.bin", stco_moov)
    upgraded, resized = _patch_moov_chunk_offsets(stco_moov, offsets_map)
    write(out / "patch_stco_upgrade.bin", upgraded)
    manifest["offset_patch"] = {
        "map": offsets_map,
        "stco_resized": resized,
    }

    ident_map = [(0, 500, 0), (500, 900, 1000)]
    stco_ident, ident_resized = _patch_moov_chunk_offsets(stco_moov, ident_map)
    write(out / "patch_stco_ident.bin", stco_ident)
    manifest["offset_patch"]["ident_map"] = ident_map
    manifest["offset_patch"]["stco_ident_resized"] = ident_resized

    tfhd_payload = struct.pack(">II", 0x000001, 1) + (1234).to_bytes(8, "big")
    moof = box(b"moof", box(b"traf", box(b"tfhd", tfhd_payload) + box(b"trun", bytes(13))))
    moof_map = [(1000, 2000, 500), (2000, 3000, 1500)]
    write(out / "patch_moof_in.bin", moof)
    write(out / "patch_moof_out.bin", patch_moof_base_offsets(moof, moof_map))
    manifest["offset_patch"]["moof_map"] = moof_map

    def tfra(version: int, entries: list[tuple[int, int]]) -> bytes:
        width = 8 if version == 1 else 4
        payload = bytes([version, 0, 0, 0]) + (1).to_bytes(4, "big")
        payload += (0).to_bytes(4, "big")  # sizes: 1/1/1-byte fields
        payload += len(entries).to_bytes(4, "big")
        for time, offset in entries:
            payload += time.to_bytes(width, "big") + offset.to_bytes(width, "big")
            payload += b"\x01\x01\x01"
        return box(b"mfra", box(b"tfra", payload))

    for version, name in ((0, "v0"), (1, "v1")):
        mfra = tfra(version, [(1000, 1100), (2000, 2100)])
        write(out / f"patch_mfra_{name}_in.bin", mfra)
        write(out / f"patch_mfra_{name}_out.bin", patch_mfra_offsets(mfra, moof_map))

    # Classic patch counts helper fixture (single audio track, audio-only key).
    buf = bytearray(classic_enc)
    counts = patch_classic_codec_boxes(buf, handlers={b"soun"})
    manifest["classic"]["patch_soun_only"] = counts

    (out / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    print("wrote mp4 fixtures to", out)


if __name__ == "__main__":
    main()
