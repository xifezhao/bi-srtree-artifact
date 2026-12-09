#!/usr/bin/env python3
"""
Neutral JSON schema, provenance, and prompt-hash validator for `results/`.
- Default mode: validates file presence, JSON schema, numeric bounds,
  `_provenance` metadata completeness, and read-only `eval/judge.sha256` integrity.
- `--check-claims`: additionally asserts the manuscript's empirical headline claims
  (e.g., 100% PIT recall, 0% LLM hallucination, 0 P1 violations, speedup vs. Mono-R*).
"""

import argparse
import ast
import hashlib
import json
import sys
from pathlib import Path

REQUIRED_FILES = [
    "exp1_pit_accuracy.json",
    "exp1_agent_eval.json",
    "exp2_indexing_scale.json",
    "exp3_concurrency.json",
    "exp4_storage_wal.json",
    "pbt_audit.json",
]


def check_provenance(obj: dict, label: str):
    assert "_provenance" in obj and isinstance(obj["_provenance"], dict), (
        f"{label}: missing _provenance metadata block"
    )
    prov = obj["_provenance"]
    assert "command" in prov and isinstance(prov["command"], str) and prov["command"], (
        f"{label}: missing _provenance.command"
    )
    assert "seed" in prov and isinstance(prov["seed"], int), (
        f"{label}: missing _provenance.seed"
    )


def check_pit(d: dict, check_claims: bool):
    check_provenance(d, "exp1_pit_accuracy.json")
    assert d["events"] > 0 and d["queries_per_class"] > 0
    assert 0.0 <= d["late_ratio"] <= 1.0
    assert len(d["results"]) == 4
    for r in d["results"]:
        assert isinstance(r["backend"], str) and r["backend"]
        for cls in ("current", "retroactive", "epistemic"):
            assert 0.0 <= r[cls]["precision"] <= 100.0
            assert 0.0 <= r[cls]["recall"] <= 100.0
    if check_claims:
        bi = [r for r in d["results"] if "Bi-SRTree" in r["backend"]][0]
        for cls in ("current", "retroactive", "epistemic"):
            assert bi[cls]["precision"] == 100.0 and bi[cls]["recall"] == 100.0


def check_agent_eval(d: dict, repo_root: Path, check_claims: bool):
    check_provenance(d, "exp1_agent_eval.json")
    judge_file = repo_root / "eval" / "judge.sha256"
    assert judge_file.exists(), "Missing eval/judge.sha256"
    frozen_hash = judge_file.read_text(encoding="utf-8").strip()
    assert d["judge_sha256"] == frozen_hash, (
        f"judge_sha256 mismatch: result={d['judge_sha256']} vs frozen={frozen_hash}"
    )
    src = (repo_root / "eval" / "run_llm_e2e_eval.py").read_text(encoding="utf-8")
    tree = ast.parse(src)
    tmpl = None
    for node in tree.body:
        if isinstance(node, ast.Assign):
            for tgt in node.targets:
                if isinstance(tgt, ast.Name) and tgt.id == "JUDGE_PROMPT_TEMPLATE":
                    tmpl = ast.literal_eval(node.value)
    assert tmpl is not None, "JUDGE_PROMPT_TEMPLATE not found in eval/run_llm_e2e_eval.py"
    computed = hashlib.sha256(tmpl.encode("utf-8")).hexdigest()
    assert computed == frozen_hash, f"Template hash drift: {computed} != {frozen_hash}"

    assert len(d["models"]) >= 1
    for m in d["models"]:
        mres = d["results"][m]
        for bname, kmap in mres.items():
            for k in ("1", "2", "4", "8", "16"):
                entry = kmap[k]
                assert 0.0 <= entry["hallucination_pct"] <= 100.0
                assert 0 <= entry["errors"] <= entry["total"] and entry["total"] > 0
        if check_claims:
            for k in ("1", "2", "4", "8", "16"):
                entry = mres["Bi-SRTree (Ours)"][k]
                assert entry["hallucination_pct"] == 0.0 and entry["errors"] == 0


def check_indexing(d: list, check_claims: bool):
    assert isinstance(d, list) and len(d) >= 1
    scales = [row["scale"] for row in d]
    assert scales == sorted(scales), "Scales must be ascending"
    for row in d:
        check_provenance(row, f"exp2_indexing_scale.json[scale={row['scale']}]")
        assert row["bisrtree_dram_mb"] >= 0.0
        for q in ("active_lookup", "historical_as_of", "range_scan_10pct"):
            for eng in ("bisrtree", "mono_rtree", "btree_1d"):
                st = row[q][eng]
                assert 0.0 <= st["p50_ms"] <= st["p95_ms"] <= st["p99_ms"]
                assert st["avg_page_reads"] >= 0.0
        if check_claims:
            assert row["active_lookup"]["bisrtree"]["avg_page_reads"] == 0.0
            for q in ("active_lookup", "historical_as_of", "range_scan_10pct"):
                assert row[q]["bisrtree"]["p95_ms"] < row[q]["mono_rtree"]["p95_ms"]


def check_concurrency(d: dict, check_claims: bool):
    check_provenance(d, "exp3_concurrency.json")
    assert len(d["lateness_sensitivity"]) >= 1
    for pt in d["lateness_sensitivity"]:
        assert 0 <= pt["late_pct"] <= 100
        assert pt["bisrtree_kops"] > 0 and pt["mono_rtree_kops"] > 0
        assert pt["crud_proxy_kops"] > 0 and pt["single_temp_proxy_kops"] > 0
    assert len(d["thread_scaling"]) >= 1
    ws = d["write_skew_audit"]
    assert ws["strict_2pl_anomalies"] >= 0 and ws["snapshot_isolation_anomalies"] >= 0
    mrw = d["mixed_rw"]
    assert mrw["writers_only_kops"] > 0 and mrw["writers_with_32_readers_kops"] > 0
    if check_claims:
        assert ws["strict_2pl_anomalies"] == 0
        assert ws["snapshot_isolation_anomalies"] > 0


def check_storage_wal(d: dict, check_claims: bool):
    check_provenance(d, "exp4_storage_wal.json")
    assert d["events"] > 0
    assert len(d["bloat"]) >= 4
    for row in d["bloat"]:
        assert row["versions"] >= 0 and row["disk_mb"] >= 0.0
    wal = d["wal_recovery"]
    assert len(wal) >= 1
    for w in wal:
        assert w["wal_frames"] > 0 and w["wal_mb"] > 0 and w["total_s"] >= 0.0
    if check_claims:
        bloat = {r["config"]: r for r in d["bloat"]}
        nocov = [v for k, v in bloat.items() if "w/o Cover-Set" in k][0]
        cov = [v for k, v in bloat.items() if "Cover-Set only" in k][0]
        coal = [v for k, v in bloat.items() if "Coalesc." in k][0]
        assert cov["versions"] < nocov["versions"]
        assert coal["disk_mb"] <= cov["disk_mb"] < nocov["disk_mb"]


def check_pbt(d: dict, check_claims: bool):
    check_provenance(d, "pbt_audit.json")
    assert d["total_transactions"] > 0 and d["threads"] >= 1
    assert d["p1_disjoint_violations"] >= 0 and d["deadlocks"] >= 0
    assert isinstance(d["passed"], bool)
    if check_claims:
        assert d["p1_disjoint_violations"] == 0 and d["deadlocks"] == 0 and d["passed"] is True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("results_dir", help="Path to results/ directory")
    parser.add_argument("--check-claims", action="store_true",
                        help="Also assert manuscript headline empirical claims")
    args = parser.parse_args()

    res_dir = Path(args.results_dir).resolve()
    repo_root = res_dir.parent
    missing = [f for f in REQUIRED_FILES if not (res_dir / f).exists()]
    if missing:
        print(f"ERROR: Missing required result files: {missing}")
        sys.exit(2)

    validators = {
        "exp1_pit_accuracy.json": lambda d: check_pit(d, args.check_claims),
        "exp1_agent_eval.json": lambda d: check_agent_eval(d, repo_root, args.check_claims),
        "exp2_indexing_scale.json": lambda d: check_indexing(d, args.check_claims),
        "exp3_concurrency.json": lambda d: check_concurrency(d, args.check_claims),
        "exp4_storage_wal.json": lambda d: check_storage_wal(d, args.check_claims),
        "pbt_audit.json": lambda d: check_pbt(d, args.check_claims),
    }

    mode = "SCHEMA + PROVENANCE + CLAIMS" if args.check_claims else "NEUTRAL SCHEMA + PROVENANCE"
    for fname in REQUIRED_FILES:
        data = json.loads((res_dir / fname).read_text(encoding="utf-8"))
        validators[fname](data)
        print(f"[OK] {fname} ({mode}) verified.")

    print(f"ALL 6 RESULT FILES PASSED ({mode}).")


if __name__ == "__main__":
    main()
