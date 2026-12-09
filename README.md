# Bi-SRTree: Serializable Bi-Temporal Knowledge Graph Evolution Artifact

[![Artifact Status](https://img.shields.io/badge/Artifact-Prepared_for_Evaluation-blue.svg)](ARTIFACT_EVALUATION.md)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-lightgrey.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.83%2B-orange.svg)](Cargo.toml)
[![Python](https://img.shields.io/badge/Python-3.10%2B-blue.svg)](requirements.txt)

> **Note on Evaluation Status**: This repository is prepared for peer-reviewed artifact evaluation accompanying our manuscript submitted to *The VLDB Journal*:
> **Serializable Bi-Temporal Knowledge Graph Evolution: Interval Splicing Algebra, Dual-Axis Indexing, and Time-Travel for Agent Memory**.
> No external artifact badges have been awarded yet; [ARTIFACT_EVALUATION.md](ARTIFACT_EVALUATION.md) provides our self-assessed reproducibility checklist.

## Overview

This repository contains the self-contained Rust/RocksDB prototype engine, baseline implementations, randomized property-based verification suite (`P1`–`P5`), and open-weights LLM agent evaluation harness.

### Methodological Transparency & Baseline Disclosures

To ensure rigorous, transparent interpretation of every archived number:

1. **In-Memory Algebraic Proxies vs. External Database Containers**:
   - The Rust microbenchmarks (`bench_pit_accuracy`, `bench_concurrency`, `bench_storage_wal`) and `eval/backends.py` compare **Bi-SRTree** against deterministic in-memory proxy implementations (`In-Place CRUD Proxy (Neo4j-style)` and `Single-Temporal Edge Proxy (Graphiti-style)`) to isolate bi-temporal algebraic semantics and indexing complexity from network/RPC variance.
   - In `bench_storage_wal`, the `In-Place CRUD Proxy` disk footprint (`61.0 MB` for 100K keys) is an analytical estimate (`640 B/record`), whereas all Bi-SRTree footprints (`527.7 MB`, `322.0 MB`, `302.8 MB`) are **real on-disk RocksDB measurements** (16 KB blocks, 10-bit Bloom filter, LZ4 compression, `--features rocksdb-backend`).
   - In `exp3_concurrency.json`, the in-memory lock-free CRUD and single-temporal proxies achieve `1.03M–1.19M ops/s` specifically because they omit 2D spatial indexing, non-destructive interval splicing, and WAL persistence. Bi-SRTree (`154.3K–381.4K ops/s`) enforces all three guarantees while outperforming the monolithic 2D R\*-Tree (`33.9K–45.0K ops/s`) by **4.6×–8.5×**.
   - Optional container drivers (`docker-compose.yml` + `eval/real_db_bench.py`) are provided for live **Neo4j 5.23** and **PostgreSQL 16 + pgvector** comparisons.

2. **Synthetic Temporal Benchmark Protocols**:
   - `eval/datasets.py` generates deterministic multi-session temporal evolution episodes (`25 entities × 5 update depths = 125 queries`) **modeled after the temporal-update protocols** of LoCoMo, LongMemEval-Temporal, and BEAM-Temporal (using controlled ground-truth timelines rather than downloading external proprietary datasets).
   - `eval/run_llm_e2e_eval.py` executes real open-weights LLM inference (`Qwen/Qwen2.5-7B-Instruct` 4-bit NF4 and `Qwen/Qwen2.5-3B-Instruct` FP16 at $T=0.0$ with `BAAI/bge-large-en-v1.5` dense retrieval) and verifies the prompt template read-only against `eval/judge.sha256` (`ac0345c6...`). `eval/run_agent_eval.py` is a lightweight CPU retrieval-only smoke test.

## Archived Verified Results (`results/`)

Measured on a 64-core Intel Xeon Platinum 8575C (`ecs.c8i.16xlarge`, 121 GiB RAM, Ubuntu 22.04) and Google Colab Tesla T4 GPU (14.6 GiB VRAM):

| Manuscript Item | Exact Command / Binary | Archived Output | Verified Headline Result |
| :--- | :--- | :--- | :--- |
| Invariant Audit (P1–P5) | `cargo test --release --features pbt-full` & `pbt_verify --txs 1000000 --threads 64` | `results/pbt_audit.json` | 1,000,000 64-thread txs; **0** P1 violations, **0** deadlocks |
| Table 3 (PIT Accuracy) | `bench_pit_accuracy --events 50000 --queries 10000 --late 0.25` | `results/exp1_pit_accuracy.json` | Bi-SRTree **100.0%** Macro-F1 (CRUD proxy 30.1%, Single-Temp proxy 75.8%) |
| Figure 3 (LLM Hallucination) | `python3 -m eval.run_llm_e2e_eval --entities 25 --seed 42 --verify-judge-hash eval/judge.sha256 --out results/exp1_agent_eval.json` | `results/exp1_agent_eval.json` | **0.0%** (0/125) on Qwen2.5-7B/3B (vs. 56% Single-Temp proxy, 68% CRUD proxy, 92–100% Flat Dense RAG) |
| Figure 4 & Table 2 (Indexing) | `bench_indexing_scale --scales 200000,500000,1000000 --keys 100000 --queries 10000` | `results/exp2_indexing_scale.json` | 1M cold `AS OF` P95 **0.024 ms** / **0.80 pg** (**3,388×** vs. 2D R\*) |
| Figure 5 (Concurrency) | `bench_concurrency --keys 100000 --ops-per-run 80000 --threads 1,4,8,16,32,64` | `results/exp3_concurrency.json` | **381.4K ops/s** (16T, 50% late; **8.5×** R\*); **0** Strict 2PL vs. **4** SI write-skew |
| Tables 4 & 5 (Storage & WAL) | `bench_storage_wal --events 10000000 --keys 100000` (`--features rocksdb-backend`) | `results/exp4_storage_wal.json` | 10M RocksDB **302.8 MB** (**13.4×** vs. append-only); 1M WAL replay **3.902 s** |

## Quick Start

### 1. Build with RocksDB Backend & Run Full Property-Based Tests (P1–P5)
```bash
cargo build --release --bins --features rocksdb-backend
cargo test --release --features pbt-full
```

### 2. Reproduce All System Benchmarks (Exact Archived Parameters)
```bash
bash scripts/run_sys_bench.sh --out results/
```

### 3. Reproduce End-to-End Open-Weights LLM Evaluation (GPU)
```bash
pip install -r requirements.txt
python3 eval/run_llm_e2e_eval.py --verify-judge-hash eval/judge.sha256 --out results/exp1_agent_eval.json
```

### 4. One-Command Full Reproduction & Strict Schema/Invariant Validation
```bash
bash scripts/reproduce_all.sh
python3 scripts/validate_results.py results/
```

### 5. Dockerized Reproduction (CPU System Benchmarks & PBT)
> **Scope Note**: The default Docker `CMD` runs `scripts/reproduce_all.sh --skip-llm`, reproducing all Rust/RocksDB system benchmarks (`Exp 1a`, `Exp 2`, `Exp 3`, `Exp 4`) and the 1M-tx PBT audit on CPU while skipping GPU LLM inference (`Figure 3`, which requires a CUDA GPU host via step 3 above).
```bash
docker build -t bi-srtree-artifact .
docker run --rm -v $(pwd)/results:/workspace/results bi-srtree-artifact
```

## Documentation & License
- Repository layout: [TREE_LIST.md](TREE_LIST.md)
- Self-assessed artifact checklist: [ARTIFACT_EVALUATION.md](ARTIFACT_EVALUATION.md)
- Citation metadata: [CITATION.cff](CITATION.cff)
- License: [Apache License 2.0](LICENSE)
