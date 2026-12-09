# ACM / IEEE 4-Badge Artifact Evaluation Guide

## Badge 1: Artifacts Available
- Publicly archived at `https://github.com/xifezhao/bi-srtree-artifact` with `LICENSE` (Apache-2.0), `CITATION.cff`, `README.md`, `TREE_LIST.md`, and frozen empirical outputs in `results/*.json`.

## Badge 2: Artifacts Evaluated – Functional
- **Build (with RocksDB compact storage)**: `cargo build --release --bins --features rocksdb-backend`
- **Unit & Property-Based Tests (P1–P5)**: `cargo test --release --features pbt-full`
- **Automated Result Validator**: `python3 scripts/validate_results.py results/`

## Badge 3: Artifacts Evaluated – Reusable
- Modular Rust library (`src/model.rs`, `src/hlc.rs`, `src/algebra.rs`, `src/index/*`, `src/tx/*`, `src/baselines/*`).
- Pinned dependencies in `Cargo.toml`, `requirements.txt`, `Dockerfile`, and `docker-compose.yml` (Neo4j 5.23 + PostgreSQL 16/pgvector).
- Configurable CLI flags on `chrono_gen`, `bench_pit_accuracy`, `bench_indexing_scale`, `bench_concurrency`, `bench_storage_wal`, `pbt_verify`, and `eval/run_llm_e2e_eval.py`.

## Badge 4: Results Reproduced
| Manuscript Item | Command / Binary | Output File | Reference Testbed |
| :--- | :--- | :--- | :--- |
| Invariant Check (P1–P5) | `pbt_verify` / `cargo test --features pbt-full` | `results/pbt_audit.json` | 64-core `ecs.c8i.16xlarge` |
| Table 3 (PIT Accuracy) | `bench_pit_accuracy` | `results/exp1_pit_accuracy.json` | 64-core `ecs.c8i.16xlarge` |
| Figure 3 (LLM Hallucination) | `python3 eval/run_llm_e2e_eval.py` | `results/exp1_agent_eval.json` | Google Colab Tesla T4 GPU |
| Figure 4 & Table 2 (Indexing) | `bench_indexing_scale` | `results/exp2_indexing_scale.json` | 64-core `ecs.c8i.16xlarge` |
| Figure 5 (Concurrency) | `bench_concurrency` | `results/exp3_concurrency.json` | 64-core `ecs.c8i.16xlarge` |
| Tables 4 & 5 (Bloat & WAL) | `bench_storage_wal` (`rocksdb-backend`) | `results/exp4_storage_wal.json` | 64-core `ecs.c8i.16xlarge` |
