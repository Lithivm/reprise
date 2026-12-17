"""Generate deterministic test fixtures for reprise-crypto tests.

Usage:
    python scripts/gen_fixtures.py [--kotone PATH]

Requires the `kotone` package on sys.path (or passed via --kotone) and `cryptography`.
The fixture files are committed so Rust tests do not depend on Python at build time.
"""

from __future__ import annotations

import argparse
import datetime as dt
import random
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIX = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures"


def _build_fixtures() -> None:
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import rsa
    from cryptography.x509.oid import NameOID

    from kotone import ckc, container, movieid, session_key, tllv

    FIX.mkdir(parents=True, exist_ok=True)

    def make_cert(key_size: int, common_name: str):
        key = rsa.generate_private_key(public_exponent=65537, key_size=key_size)
        name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, common_name)])
        now = dt.datetime.now(dt.timezone.utc)
        cert = (
            x509.CertificateBuilder()
            .subject_name(name)
            .issuer_name(name)
            .public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - dt.timedelta(days=1))
            .not_valid_after(now + dt.timedelta(days=7))
            .sign(key, hashes.SHA256())
        )
        return key, cert.public_bytes(serialization.Encoding.DER)

    # --- certificate bundle + leaf key (1024-bit first, 2048-bit leaf) ---
    _, first_der = make_cert(1024, "fps intermediate")
    leaf_key, leaf_der = make_cert(2048, "fps leaf")
    bundle = first_der + leaf_der
    (FIX / "cert_bundle.der").write_bytes(bundle)
    (FIX / "leaf_key_pkcs8.der").write_bytes(
        leaf_key.private_bytes(
            serialization.Encoding.DER,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )

    # --- SPC v2 (fixed spck/iv; OAEP salt is random, verified by parsing) ---
    tllv48 = bytes(range(16)) * 3
    spck = bytes.fromhex("00112233445566778899aabbccddeeff")
    iv = bytes.fromhex("f0e0d0c0b0a090807060504030201000")
    (FIX / "spc_v2_expected.bin").write_bytes(
        container.build_spc(tllv48, bundle, spck=spck, data_iv=iv)
    )

    # --- SPC v3 (deterministic given master_key) ---
    raw_v3, _, _ = container.build_spc_v3_container(
        tllv48, bundle, master_key=spck
    )
    (FIX / "spc_v3_expected.bin").write_bytes(raw_v3)

    # --- CKC v1 ---
    def pack_slab(tag: int, value: bytes) -> bytes:
        total = ((len(value) + 15) // 16) * 16 if value else 16
        pad = bytes(total - len(value))
        return struct.pack(">QII", tag, total, len(value)) + value + pad

    r1 = bytes(range(44))
    seed = bytes(range(16))
    sk = bytes(range(16, 32))
    content_key = bytes(range(32, 48))
    content_iv = bytes(range(48, 64))
    enc_key = container.aes128_ecb_encrypt(sk, content_key)
    plain = pack_slab(ckc.TAG_R1, r1) + pack_slab(ckc.TAG_ENCRYPTED_CK, content_iv + enc_key)
    ckc_iv = bytes(range(16, 32))
    wrap_key = ckc.ckc_wrap_key(r1, seed)
    ct = container.aes128_cbc_encrypt_nopad(wrap_key, ckc_iv, plain)
    (FIX / "ckc_v1_expected.bin").write_bytes(
        struct.pack(">II", 1, 0) + ckc_iv + struct.pack(">I", len(ct)) + ct
    )

    # --- CKC extended (video key format) ---
    ext_blob = bytes(range(256)) + bytes(range(192))
    ext_header = struct.pack(">II", 1, 0xEEAF6EA4) + b"\x00" * 4 + bytes(range(20))
    ext_iv = bytes.fromhex("3ae4f55995491e7afed41100600534a6")
    ext_val = struct.pack(">II", 0x20, len(ext_blob)) + ext_iv + bytes(range(16)) + ext_header + ext_blob
    ext_plain = (
        pack_slab(ckc.TAG_R1, r1)
        + pack_slab(ckc.TAG_EXTENDED_CK, ext_val)
        + pack_slab(ckc.TAG_SESSION_KEY_VERSION_USED, struct.pack(">IIQ", 1, 0, ckc.SESSION_KEY_GENERIC))
        + pack_slab(ckc.TAG_HDCP, struct.pack(">QQ", ckc.HDCP_NOT_REQUIRED, 0))
        + pack_slab(ckc.TAG_SECURITY_LEVEL_REQUIRED, struct.pack(">IIQ", 1, 0, ckc.SECURITY_LEVEL_BASELINE))
    )
    ext_ct = container.aes128_cbc_encrypt_nopad(wrap_key, ckc_iv, ext_plain)
    (FIX / "ckc_ext_expected.bin").write_bytes(
        struct.pack(">II", 1, 0x00003611) + ckc_iv + struct.pack(">I", len(ext_ct)) + ext_ct
    )

    # --- SessionKeyR1 (fixed all inputs) ---
    r2 = bytes(range(21))
    blob, integrity = session_key.build_session_key_r1(
        r2,
        sk=bytes(range(16)),
        hu=bytes(range(16, 36)),
        r1=bytes(range(36, 80)),
        iv=bytes(range(16)),
        integrity=bytes(range(16, 32)),
    )
    (FIX / "session_key_r1_expected.bin").write_bytes(blob)
    (FIX / "session_key_r1_integrity_expected.bin").write_bytes(integrity)

    # --- MovieId PRNG vectors ---
    for seed in (12345, 7):
        trace = movieid.MovieIdGenerator(seed=seed).next_movie_id_with_trace()
        lines = [
            trace["movie_id_hex"],
            str(trace["mti_after"]),
            str(trace["twists"]),
            str(trace["words"]),
            str(trace["rejected_zero_bytes"]),
        ]
        (FIX / f"movieid_seed_{seed}.txt").write_text("\n".join(lines) + "\n", encoding="ascii")

    # --- TLLV stream generated by kotone with random.Random(123) ---
    rng = random.Random(123)
    stream = tllv.build_tllv_stream(
        "skd://example.invalid/p42/c7", 42, 0x1122334455667788, 1_700_000_000, rng
    )
    (FIX / "tllv_stream_seed123.bin").write_bytes(stream)

    print("fixtures written to", FIX)
    for path in sorted(FIX.iterdir()):
        print(f"  {path.name}: {path.stat().st_size} bytes")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--kotone", default=None, help="path to the kotone repo root")
    args = parser.parse_args()
    if args.kotone:
        sys.path.insert(0, args.kotone)
    _build_fixtures()


if __name__ == "__main__":
    main()
