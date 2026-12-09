#!/usr/bin/env bash
set -euo pipefail

SKIP_LLM=0
if [[ "${1:-}" == "--skip-llm" ]]; then
  SKIP_LLM=1
fi

echo "=== Bi-SRTree Full Artifact Reproduction Suite ==="
mkdir -p data results

echo "[1/5] Running Rust unit & full property-based verification suite (P1-P5, 512 cases)..."
cargo test --release --features pbt-full

echo "[2/5] Running system benchmarks with RocksDB backend (Exp 1a, Exp 2, Exp 3, Exp 4)..."
bash scripts/run_sys_bench.sh --out results/

if [[ "$SKIP_LLM" -eq 0 ]]; then
  echo "[3/5] Running end-to-end open-weights LLM evaluation (Exp 1b, Qwen2.5-7B/3B + BGE-large, T=0.0)..."
  python3 -m eval.run_llm_e2e_eval \
    --entities 25 \
    --seed 42 \
    --late-ratio 0.25 \
    --models "Qwen/Qwen2.5-7B-Instruct,Qwen/Qwen2.5-3B-Instruct" \
    --verify-judge-hash eval/judge.sha256 \
    --out results/exp1_agent_eval.json
else
  echo "[3/5] Skipping GPU LLM evaluation (--skip-llm); keeping archived results/exp1_agent_eval.json..."
fi

echo "[4/5] Running concurrent 1M-tx 64-thread PBT audit with live deadlock watchdog..."
./target/release/pbt_verify --txs 1000000 --threads 64 --seed 42 --out results/pbt_audit.json

echo "[5/5] Validating all 6 result JSON schemas, judge hash, and invariants..."
python3 scripts/validate_results.py results/

echo "=== ALL ARTIFACT CHECKS PASSED ==="
