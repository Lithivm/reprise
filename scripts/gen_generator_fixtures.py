"""Generate generator/options golden fixtures with kotone (MIT) for cross-language tests.

Usage: python scripts/gen_generator_fixtures.py --kotone <path-to-kotone-repo>
"""

import argparse
import random
import sys
from pathlib import Path

FIX = Path(__file__).resolve().parent.parent / "crates" / "reprise-crypto" / "tests" / "fixtures"

KEY_URI = "skd://example.invalid/p7/c2"


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--kotone", required=True)
    args = ap.parse_args()
    sys.path.insert(0, str(Path(args.kotone).resolve()))

    from kotone import device_auth, generator, options

    bundle = (FIX / "cert_bundle.der").read_bytes()

    # 1. generator seed=99 (default mac client SpcRequest)
    res99 = generator.generate(
        generator.SpcRequest(
            cert_der=bundle,
            key_uri=KEY_URI,
            adam_id=7,
            now=1_700_000_000,
            seed=99,
        )
    )
    (FIX / "generator_seed99_tllv.bin").write_bytes(res99.tllv)
    (FIX / "generator_seed99_tllv.hex").write_text(res99.tllv.hex())
    print("seed99 summary:", {k: res99.summary[k] for k in ("movie_id", "r2_hex", "r1_integrity_hex", "dask_hex", "payload_len")})

    # 2. apply_tllv_options windows seed=23
    spck = b"\x55" * 16
    base = generator.generate(
        generator.SpcRequest(
            cert_der=bundle,
            key_uri="skd://example.invalid/p1/c2",
            adam_id=42,
            spck=spck,
            seed=23,
            now=1_700_000_000,
        )
    )
    (FIX / "generator_seed23_base_tllv.bin").write_bytes(base.tllv)
    win_opts = options.SpcTllvOptions.windows_client()
    import dataclasses

    win_opts = dataclasses.replace(
        win_opts,
        windows_ext_context=options.SpcTllvOptions.encode_windows_ext_context_value(0x1122334455667788),
    )
    rebuilt, aligned = generator.apply_tllv_options(
        base.data,
        cert_der=bundle,
        spck=spck,
        options=win_opts,
        seed=23,
        container_version=2,
    )
    (FIX / "generator_seed23_windows_aligned.bin").write_bytes(aligned)
    print("seed23 aligned len:", len(aligned))

    # 3. macos v3 video seed=19 (matches kotone test_options_and_v3)
    dev_id = device_auth.encode_macos_device_identity_from_uuid(
        "A1B2C3D4-E5F6-4789-ABCD-0123456789AB",
        os_version=0x001A0703,
    )
    ext_auth = device_auth.encode_ext_device_auth_block(
        cert_der=bundle,
        nonce=b"\x11" * 16,
        session_material=b"\x22" * 32,
        auth_type=device_auth.EXT_DEVICE_AUTH_TYPE_MACOS,
    )
    mac_ext = bytes.fromhex("0102030405060708")
    as_attest = b"\x30\x82\x00\x20" + b"\x55" * 32
    as_chip = bytes(range(28))
    r2_v3 = b"\x01" + b"\x33" * 20
    sk_r1_v3 = options.SKR1_V3_VERSION_UUID + b"\x44" * 80
    opts = options.SpcTllvOptions.macos_v3_video(
        main=True,
        ext_device_auth=ext_auth,
        device_identity=dev_id,
        macos_platform_ext=mac_ext,
        apple_silicon_attestation=as_attest,
        apple_silicon_chip_id=as_chip,
        r2_v3=r2_v3,
        sk_r1_v3=sk_r1_v3,
    )
    res_v3 = generator.build_spc_v3_video(
        bundle,
        "skd://example.invalid/p1503996182/c2",
        6798854408,
        seed=19,
        now=1_700_000_000,
        tllv_options=opts,
    )
    (FIX / "generator_seed19_macos_v3_tllv.bin").write_bytes(res_v3.tllv)
    (FIX / "generator_seed19_macos_v3_data.bin").write_bytes(res_v3.data)

    # 4. PyRandom sanity probes: random.Random(seed ^ const).randbytes(n)
    probes = []
    for seed, const, n in [
        (99, generator.SEED_TLLV, 16),
        (99, generator.SEED_EXT, 48),
        (23, 0x13572468, 21),
        (12345, 0, 21),
    ]:
        r = random.Random(seed ^ const)
        probes.append(f"{seed} {const} {n} {r.randbytes(n).hex()}")
    (FIX / "pyrandom_probes.txt").write_text("\n".join(probes) + "\n")
    print("wrote generator fixtures to", FIX)


if __name__ == "__main__":
    main()
