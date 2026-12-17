"""Generate deterministic kbsync packet fixtures from hiro."""
from __future__ import annotations

import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
sys.path.insert(0, str(HIRO))

from hiro import kbsync  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "reprise-crypto" / "tests" / "fixtures"

DSID = 0x0123456789ABCDEF
CONTEXT = bytes(range(1, 13))
PAYLOAD48 = bytes(range(1, 49))
TRAILER16 = bytes(range(101, 117))


def hardware(length: int) -> bytes:
    return bytes((i * 13 + 7) & 0xFF for i in range(length))


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for length in (6, 18, 20):
        packet = kbsync.generate_kbsync(
            DSID,
            hardware(length),
            context=CONTEXT,
            tx_type=1,
            rand1=0x12345,
            rand52=0x6789,
            nonce31=0x13579BDF,
            payload48=PAYLOAD48,
            trailer16=TRAILER16,
        )
        name = f"kbsync_{length}.bin"
        (OUT / name).write_bytes(packet)
        assert len(packet) == 164
        print("wrote", name)


if __name__ == "__main__":
    main()
