#!/usr/bin/env bash
set -euo pipefail

OUT_DIR="${1:-results}"
if [[ "${1:-}" == "--out" ]]; then
  OUT_DIR="${2:-results}"
fi
mkdir -p "$OUT_DIR"

echo "--- Building release binaries with real RocksDB compact storage backend ---"
cargo build --release --bins --features rocksdb-backend

echo "--- Exp 1a: Storage-layer PIT Accuracy (50K events, 10K queries/class, 25% late) ---"
./target/release/bench_pit_accuracy \
  --events "${PIT_EVENTS:-50000}" \
  --queries "${PIT_QUERIES:-10000}" \
  --late "${PIT_LATE:-0.25}" \
  --out "$OUT_DIR/exp1_pit_accuracy.json"

echo "--- Exp 2: Dual-Axis Indexing Performance (200K, 500K, 1M) ---"
./target/release/bench_indexing_scale \
  --scales "${INDEX_SCALES:-200000,500000,1000000}" \
  --keys "${INDEX_KEYS:-100000}" \
  --queries "${INDEX_QUERIES:-10000}" \
  --out "$OUT_DIR/exp2_indexing_scale.json"

echo "--- Exp 3: Out-of-Order Ingestion & 64-Core Concurrency Scaling ---"
./target/release/bench_concurrency \
  --keys "${CONC_KEYS:-100000}" \
  --ops-per-run "${CONC_OPS:-80000}" \
  --threads "${CONC_THREADS:-1,4,8,16,32,64}" \
  --out "$OUT_DIR/exp3_concurrency.json"

echo "--- Exp 4: 10M-Event RocksDB Storage Amplification & ARIES WAL Recovery ---"
./target/release/bench_storage_wal \
  --events "${STORAGE_EVENTS:-10000000}" \
  --keys "${STORAGE_KEYS:-100000}" \
  --wal-lengths "${WAL_LENGTHS:-100000,250000,500000,1000000}" \
  --out "$OUT_DIR/exp4_storage_wal.json"
