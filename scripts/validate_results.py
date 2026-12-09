#!/usr/bin/env python3
"""
Strict JSON schema, provenance, and scientific invariant validator for all
archived experimental results in `results/`.
"""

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


def check_pit(d: dict):
    assert d["events"] > 0 and d["queries_per_class"] > 0
    assert 0.0 <= d["late_ratio"] <= 1.0
    assert len(d["results"]) == 4
    bi = [r for r in d["results"] if "Bi-SRTree" in r["backend"]][0]
    for cls in ("current", "retroactive", "epistemic"):
        for r in d["results"]:
            assert 0.0 <= r[cls]["precision"] <= 100.0
            assert 0.0 <= r[cls]["recall"] <= 100.0
        assert bi[cls]["precision"] == 100.0, f"Bi-SRTree {cls} P != 100"
        assert bi[cls]["recall"] == 100.0, f"Bi-SRTree {cls} R != 100"


def check_agent_eval(d: dict, repo_root: Path):
    judge_file = repo_root / "eval" / "judge.sha256"
    assert judge_file.exists(), "Missing eval/judge.sha256"
    frozen_hash = judge_file.read_text(encoding="utf-8").strip()
    assert d["judge_sha256"] == frozen_hash, (
        f"judge_sha256 mismatch: result={d['judge_sha256']} vs frozen={frozen_hash}"
    )
    # Cross-check against JUDGE_PROMPT_TEMPLATE in eval/run_llm_e2e_eval.py via AST (no torch import needed)
    import ast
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

    assert len(d["models"]) >= 2
    for m in d["models"]:
        mres = d["results"][m]
        for k in ("1", "2", "4", "8", "16"):
            entry = mres["Bi-SRTree (Ours)"][k]
            assert entry["hallucination_pct"] == 0.0 and entry["errors"] == 0
            assert entry["total"] == 25


def check_indexing(d: list):
    assert len(d) >= 3
    scales = [row["scale"] for row in d]
    assert scales == sorted(scales), "Scales must be strictly ascending"
    for row in d:
        assert row["bisrtree_dram_mb"] > 0
        assert row["active_lookup"]["bisrtree"]["avg_page_reads"] == 0.0
        for q in ("active_lookup", "historical_as_of", "range_scan_10pct"):
            bi_p95 = row[q]["bisrtree"]["p95_ms"]
            rt_p95 = row[q]["mono_rtree"]["p95_ms"]
            assert bi_p95 > 0 and rt_p95 > bi_p95, f"Expected Bi-SRTree faster than Mono-R* in {q}"


def check_concurrency(d: dict):
    assert len(d["lateness_sensitivity"]) >= 5
    assert len(d["thread_scaling"]) >= 5
    ws = d["write_skew_audit"]
    assert ws["strict_2pl_anomalies"] == 0, "Strict 2PL must have 0 write-skew anomalies"
    assert ws["snapshot_isolation_anomalies"] > 0, "SI control must reproduce >0 write-skew anomalies"
    mrw = d["mixed_rw"]
    assert mrw["writers_only_kops"] > 0 and mrw["writers_with_32_readers_kops"] > 0


def check_storage_wal(d: dict):
    assert d["events"] >= 1_000_000
    bloat = {r["config"]: r for r in d["bloat"]}
    nocov = [v for k, v in bloat.items() if "w/o Cover-Set" in k][0]
    cov = [v for k, v in bloat.items() if "Cover-Set only" in k][0]
    coal = [v for k, v in bloat.items() if "Coalesc." in k][0]
    assert cov["versions"] < nocov["versions"], "Cover-Set must reduce physical versions"
    assert coal["disk_mb"] <= cov["disk_mb"] < nocov["disk_mb"], "Compaction/Cover-Set must reduce disk_mb"
    wal = d["wal_recovery"]
    assert len(wal) >= 4
    frames = [r["wal_frames"] for r in wal]
    totals = [r["total_s"] for r in wal]
    assert frames == sorted(frames) and totals == sorted(totals), "WAL recovery must scale monotonically"


def check_pbt(d: dict):
    assert d["total_transactions"] >= 100_000
    assert d["threads"] >= 1
    assert d["p1_disjoint_violations"] == 0, "P1 violation detected!"
    assert d["deadlocks"] == 0, "Deadlock detected!"
    assert d["passed"] is True, "PBT audit did not pass!"


def main():
    if len(sys.argv) < 2:
        print("Usage: validate_results.py <results_dir>")
        sys.exit(1)
    res_dir = Path(sys.argv[1]).resolve()
    repo_root = res_dir.parent
    missing = [f for f in REQUIRED_FILES if not (res_dir / f).exists()]
    if missing:
        print(f"ERROR: Missing required result files: {missing}")
        sys.exit(2)

    validators = {
        "exp1_pit_accuracy.json": check_pit,
        "exp1_agent_eval.json": lambda d: check_agent_eval(d, repo_root),
        "exp2_indexing_scale.json": check_indexing,
        "exp3_concurrency.json": check_concurrency,
        "exp4_storage_wal.json": check_storage_wal,
        "pbt_audit.json": check_pbt,
    }

    for fname in REQUIRED_FILES:
        data = json.loads((res_dir / fname).read_text(encoding="utf-8"))
        validators[fname](data)
        print(f"[OK] {fname} schema & invariants verified.")

    print("ALL 6 ARCHIVED RESULT FILES PASSED STRICT SCHEMA & INVARIANT VALIDATION.")


if __name__ == "__main__":
    main()
