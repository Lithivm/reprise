"""Extract deterministic auth golden fixtures from hiro's parity test."""
from __future__ import annotations

import re
import sys
from pathlib import Path

HIRO = Path(r"C:\Users\Administrator\AppData\Local\Temp\opencode\hiro")
ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates" / "reprise-auth" / "tests" / "fixtures"


def extract_hex(text: str, name: str) -> bytes:
    match = re.search(rf"{name} = bytes\.fromhex\(\s*\"([0-9a-fA-F\s]+)\"\s*\)", text)
    if not match:
        raise SystemExit(f"constant {name} not found")
    return bytes.fromhex(re.sub(r"\s+", "", match.group(1)))


def main() -> None:
    source = (HIRO / "tests" / "test_adi_parity.py").read_text(encoding="utf-8")
    OUT.mkdir(parents=True, exist_ok=True)
    for name, filename in [
        ("REF_STORE_ADI_PB", "ref_store_adi.pb"),
        ("STORE_SEC_RAW", "store_sec_raw.bin"),
    ]:
        if name == "STORE_SEC_RAW":
            data = bytes((0x21 + i * 0x1D) & 0xFF for i in range(272))
        else:
            data = extract_hex(source, name)
        (OUT / filename).write_bytes(data)
        print("wrote", filename, len(data))


if __name__ == "__main__":
    main()
