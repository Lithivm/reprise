"""Generate deterministic sbsync packet fixtures from hiro."""
from __future__ import annotations

import struct
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro import sbsync  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures"

MACHINE_ID_18 = bytes.fromhex("3b28f739c3319708347dde1836c1ab6eb66a")
IN60 = bytes((i * 3 + 1) & 0xFF for i in range(60))
CONTEXT = bytes(range(12))
TLV8 = bytes(range(48))
TLV9 = bytes(range(16))
TLV10 = bytes((i * 7) & 0xFF for i in range(103))
TS = 1700000000


def pads_for(bootstrap: bool) -> list[bytes]:
    values_lens = [
        4, 8, 4, 4, 4, 8, 60, 4, 48, 16,
        len(sbsync.BOOTSTRAP_TLV10) if bootstrap else 103,
        8, 16,
        len(sbsync.BOOTSTRAP_TLV13) if bootstrap else 12,
    ]
    pads = []
    for idx, ((_, _, plen, _), vlen) in enumerate(zip(sbsync.TLV_TAGS, values_lens)):
        if bootstrap and idx == 10:
            plen = 32
        pad_len = plen - vlen
        pads.append(bytes((idx * 17 + j) & 0xFF for j in range(pad_len)))
    return pads


def build(*, sync_type: int, bootstrap: bool) -> bytes:
    return sbsync.generate_sbsync(
        dsid=0x3E843A243,
        sync_type=sync_type,
        in60=IN60,
        machine_id18=MACHINE_ID_18,
        context=CONTEXT,
        tlv8=TLV8,
        tlv10=TLV10,
        timestamp=TS,
        nonce4=bytes([1, 2, 3, 4]),
        tlv9=TLV9,
        tlv11=struct.pack(">Q", TS if sync_type == 303 else TS + sbsync.FSI_EXPIRY_WINDOW_SECONDS),
        tlv_pads=pads_for(bootstrap),
        bootstrap=bootstrap,
    )


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    cases = {
        "sbsync_708.bin": build(sync_type=302, bootstrap=False),
        "sbsync_303_708.bin": build(sync_type=303, bootstrap=False),
        "sbsync_628.bin": build(sync_type=308, bootstrap=True),
    }
    for name, payload in cases.items():
        (OUT / name).write_bytes(payload)
        dec = sbsync.decrypt_sbsync(payload, dsid=0x3E843A243, machine_id18=MACHINE_ID_18)
        assert dec["mac_ok"] and dec["header_ok"], name
    print("wrote", sorted(cases))


if __name__ == "__main__":
    main()
