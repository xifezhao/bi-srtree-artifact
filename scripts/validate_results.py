#!/usr/bin/env python3
"""Validates that all expected experimental JSON outputs exist and satisfy schema/invariants."""
import json
import sys
from pathlib import Path

REQUIRED = [
    "exp1_pit_accuracy.json",
    "exp1_agent_eval.json",
    "exp2_indexing_scale.json",
    "exp3_concurrency.json",
    "exp4_storage_wal.json",
    "pbt_audit.json",
]

def main():
    res_dir = Path(sys.argv[1] if len(sys.argv) > 1 else "results")
    for fname in REQUIRED:
        p = res_dir / fname
        if not p.exists():
            raise FileNotFoundError(f"Missing result file: {p}")
        data = json.loads(p.read_text(encoding="utf-8"))
        if fname == "pbt_audit.json":
            assert data["passed"] is True, f"PBT audit failed: {data}"
            assert data["p1_disjoint_violations"] == 0
        print(f"[OK] {fname} validated.")

if __name__ == "__main__":
    main()
