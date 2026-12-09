#!/usr/bin/env bash
set -euo pipefail

echo "=== Bi-SRTree Full Artifact Reproduction (ACM/IEEE 4-Badge Suite) ==="
mkdir -p data results

echo "[1/5] Running Rust unit & property-based verification suite (P1-P5)..."
cargo test --release --features pbt-full

echo "[2/5] Running system benchmarks (Exp 1a, Exp 2, Exp 3, Exp 4)..."
bash scripts/run_sys_bench.sh --out results/

echo "[3/5] Running downstream agent & BGE-large-en-v1.5 evaluation (Exp 1b)..."
python3 -m eval.run_agent_eval \
  --benchmarks locomo,longmemeval,beam \
  --temp 0.0 \
  --judge-hash eval/judge.sha256 \
  --use-bge \
  --out results/exp1_agent_eval.json

echo "[4/5] Running concurrent 1M-tx PBT audit..."
./target/release/pbt_verify --txs 1000000 --threads 16 --out results/pbt_audit.json

echo "[5/5] Validating all result JSON schemas..."
python3 scripts/validate_results.py results/

echo "=== ALL ARTIFACT CHECKS PASSED ==="
