#!/usr/bin/env python3
"""生成 RBJ 双二阶系数参考向量（tests/fixtures/eq/rbj_reference.json）。

reprise 运行时不依赖 Python；本脚本只在开发机生成对照 fixture。
实现为 RBJ Audio EQ Cookbook 公式的独立复算（与 Rust 实现互为对照）。
"""
import json
import math
import sys
from pathlib import Path

CASES = [
    # (kind, sample_rate, freq, gain_db, q)
    ("peaking", 44100, 1000.0, 6.0, 1.1),
    ("peaking", 44100, 1000.0, -6.0, 1.1),
    ("peaking", 48000, 31.5, 12.0, 1.1),
    ("peaking", 96000, 20000.0, 3.0, 2.0),
    ("low_shelf", 44100, 20.0, 6.0, 0.7),
    ("low_shelf", 44100, 200.0, -6.0, 0.7),
    ("high_shelf", 48000, 20000.0, 6.0, 0.7),
    ("high_shelf", 44100, 8000.0, -9.0, 1.0),
]


def rbj(kind, fs, f0, gain_db, q):
    a = 10 ** (gain_db / 40.0)
    w0 = 2.0 * math.pi * f0 / fs
    cw = math.cos(w0)
    sw = math.sin(w0)
    alpha = sw / (2.0 * q)
    if kind == "peaking":
        b0 = 1 + alpha * a
        b1 = -2 * cw
        b2 = 1 - alpha * a
        a0 = 1 + alpha / a
        a1 = -2 * cw
        a2 = 1 - alpha / a
    else:
        t = sw * math.sqrt(2 * a)
        if kind == "low_shelf":
            b0 = a * ((a + 1) - (a - 1) * cw + t)
            b1 = 2 * a * ((a - 1) - (a + 1) * cw)
            b2 = a * ((a + 1) - (a - 1) * cw - t)
            a0 = (a + 1) + (a - 1) * cw + t
            a1 = -2 * ((a - 1) + (a + 1) * cw)
            a2 = (a + 1) + (a - 1) * cw - t
        else:  # high_shelf
            b0 = a * ((a + 1) + (a - 1) * cw + t)
            b1 = -2 * a * ((a - 1) + (a + 1) * cw)
            b2 = a * ((a + 1) + (a - 1) * cw - t)
            a0 = (a + 1) - (a - 1) * cw + t
            a1 = 2 * ((a - 1) - (a + 1) * cw)
            a2 = (a + 1) - (a - 1) * cw - t
    return [v / a0 for v in (b0, b1, b2, a1, a2)]


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else None
    doc = [
        {
            "kind": kind,
            "rate": rate,
            "freq": freq,
            "gain_db": gain,
            "q": q,
            "coeffs": rbj(kind, rate, freq, gain, q),
        }
        for kind, rate, freq, gain, q in CASES
    ]
    text = json.dumps(doc, indent=2) + "\n"
    if out is None:
        out = Path(__file__).resolve().parents[1] / "crates/reprise-runtime/tests/fixtures/eq/rbj_reference.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(text, encoding="utf-8")
    print(f"已生成 {out}（{len(doc)} 组）")


if __name__ == "__main__":
    main()
