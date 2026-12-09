#!/usr/bin/env bash
set -euo pipefail

OUT_DIR="${1:-results}"
if [[ "$1" == "--out" ]]; then
  OUT_DIR="${2:-results}"
fi
mkdir -p "$OUT_DIR"

cargo build --release --bins

echo "--- Exp 1a: Storage-layer PIT Accuracy ---"
./target/release/bench_pit_accuracy --events 20000 --queries 10000 --late 0.25 --out "$OUT_DIR/exp1_pit_accuracy.json"

echo "--- Exp 2: Dual-Axis Indexing Performance (1M-10M or configured scales) ---"
./target/release/bench_indexing_scale --scales "${INDEX_SCALES:-1000000,2000000,5000000,10000000}" --keys "${INDEX_KEYS:-100000}" --queries "${INDEX_QUERIES:-10000}" --out "$OUT_DIR/exp2_indexing_scale.json"

echo "--- Exp 3: Out-of-Order Ingestion & Concurrency Scaling ---"
./target/release/bench_concurrency --keys "${CONC_KEYS:-100000}" --ops-per-run "${CONC_OPS:-80000}" --threads "${CONC_THREADS:-1,4,8,16,32,64}" --out "$OUT_DIR/exp3_concurrency.json"

echo "--- Exp 4: Storage Amplification & ARIES WAL Recovery ---"
./target/release/bench_storage_wal --events "${STORAGE_EVENTS:-1000000}" --keys "${STORAGE_KEYS:-100000}" --wal-lengths "${WAL_LENGTHS:-100000,250000,500000,1000000}" --out "$OUT_DIR/exp4_storage_wal.json"
