# Self-Assessed Artifact Evaluation Checklist (Prepared for Submission)

> This document is a **self-assessed checklist** prepared for artifact evaluation reviewers; no external badges have been awarded yet.

## 1. Availability
- Public repository at `https://github.com/xifezhao/bi-srtree-artifact` with full verbatim [Apache License 2.0](LICENSE), [CITATION.cff](CITATION.cff), [README.md](README.md), [TREE_LIST.md](TREE_LIST.md), locked `Cargo.lock`, pinned `requirements.txt`, and frozen `results/*.json` with provenance metadata.

## 2. Functionality
- **Build (with real RocksDB compact storage)**: `cargo build --release --bins --features rocksdb-backend`
- **Unit & Property-Based Tests (P1–P5)**: `cargo test --release --features pbt-full` (scales PBT case count **8×**, from 64 to 512 cases via `#[cfg(feature = "pbt-full")]`)
- **Live Deadlock Watchdog**: `pbt_verify` monitors atomic transaction progress across all 64 worker threads and detects stalls/deadlocks in real time.
- **Strict Schema & Invariant Validator**: `python3 scripts/validate_results.py results/` checks JSON schemas, metric bounds, `eval/judge.sha256` integrity, and cross-file invariants.

## 3. Reusability
- Modular Rust library (`src/model.rs`, `src/hlc.rs`, `src/algebra.rs`, `src/index/*`, `src/tx/*`, `src/baselines/*`).
- Pinned dependencies (`Cargo.lock`, exact `==` versions in `requirements.txt`, version-pinned `Dockerfile`).
- Configurable CLI flags on all Rust binaries and Python evaluation scripts.
- Transparent proxy naming (`In-Place CRUD Proxy (Neo4j-style)`, `Single-Temporal Edge Proxy (Graphiti-style)`) plus optional live container drivers (`docker-compose.yml` + `eval/real_db_bench.py`) for Neo4j 5.23 and PostgreSQL 16 + pgvector.

## 4. Reproducibility Mapping
| Manuscript Item | Exact Command / Binary | Output File | Reference Testbed |
| :--- | :--- | :--- | :--- |
| Invariant Check (P1–P5) | `pbt_verify --txs 1000000 --threads 64` | `results/pbt_audit.json` | 64-core `ecs.c8i.16xlarge` |
| Table 3 (PIT Accuracy) | `bench_pit_accuracy --events 50000 --queries 10000 --late 0.25` | `results/exp1_pit_accuracy.json` | 64-core `ecs.c8i.16xlarge` |
| Figure 3 (LLM Hallucination) | `python3 -m eval.run_llm_e2e_eval --entities 25 --seed 42 --verify-judge-hash eval/judge.sha256` | `results/exp1_agent_eval.json` | Google Colab Tesla T4 GPU |
| Figure 4 & Table 2 (Indexing) | `bench_indexing_scale --scales 200000,500000,1000000 --keys 100000 --queries 10000` | `results/exp2_indexing_scale.json` | 64-core `ecs.c8i.16xlarge` |
| Figure 5 (Concurrency) | `bench_concurrency --keys 100000 --ops-per-run 80000 --threads 1,4,8,16,32,64` | `results/exp3_concurrency.json` | 64-core `ecs.c8i.16xlarge` |
| Tables 4 & 5 (Bloat & WAL) | `bench_storage_wal --events 10000000 --keys 100000` (`--features rocksdb-backend`) | `results/exp4_storage_wal.json` | 64-core `ecs.c8i.16xlarge` |
