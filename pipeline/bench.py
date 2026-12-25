"""Baseline against Rust: benchmark comparator for Rom-2-Rust."""
from __future__ import annotations

import json
import sys
from pathlib import Path

HIGHER_IS_BETTER = {"throughput_ops_s", "fps_avg", "fps_p5"}


def compare(baseline_path: Path, rust_path: Path) -> int:
    base = json.loads(baseline_path.read_text("utf-8"))
    rust = json.loads(rust_path.read_text("utf-8"))
    keys = sorted(set(base) & set(rust))
    if not keys:
        print("No overlapping benchmark metrics found.")
        return 1

    print(f"{'Metric':<24} {'Baseline':>12} {'Rust':>12} {'Speedup/Ratio':>15}  Status")
    print("-" * 74)
    regressions = 0
    for k in keys:
        b = float(base[k])
        r = float(rust[k])
        if b <= 0 or r <= 0:
            print(f"{k:<24} {b:>12.2f} {r:>12.2f} {'N/A':>15}  SKIP")
            continue
        if k in HIGHER_IS_BETTER:
            ratio = r / b
            ok = ratio >= 1.0
        else:
            ratio = b / r
            ok = ratio >= 1.0
        status = "FASTER" if ratio > 1.02 else ("EQUAL" if ratio >= 0.98 else "SLOWER")
        if not ok and status == "SLOWER":
            regressions += 1
        print(f"{k:<24} {b:>12.2f} {r:>12.2f} {ratio:>14.2f}x  {status}")
    return 1 if regressions else 0


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("Usage: bench_gate.py BASELINE.json RUST.json")
    sys.exit(compare(Path(sys.argv[1]), Path(sys.argv[2])))
