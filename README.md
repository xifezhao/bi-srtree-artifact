# Bi-SRTree: Serializable Bi-Temporal Knowledge Graph Evolution Artifact

[![Artifacts Available](https://img.shields.io/badge/ACM_IEEE-Artifacts_Available-blue.svg)](ARTIFACT_EVALUATION.md)
[![Artifacts Functional](https://img.shields.io/badge/ACM_IEEE-Artifacts_Evaluated_Functional-brightgreen.svg)](ARTIFACT_EVALUATION.md)
[![Artifacts Reusable](https://img.shields.io/badge/ACM_IEEE-Artifacts_Evaluated_Reusable-brightgreen.svg)](ARTIFACT_EVALUATION.md)
[![Results Reproduced](https://img.shields.io/badge/ACM_IEEE-Results_Reproduced-orange.svg)](ARTIFACT_EVALUATION.md)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-lightgrey.svg)](LICENSE)

This repository contains the complete, self-contained Rust/RocksDB prototype engine, baseline implementations, randomized property-based verification suite (`P1`–`P5`), and open-weights LLM agent evaluation harness accompanying:

> **Serializable Bi-Temporal Knowledge Graph Evolution: Interval Splicing Algebra, Dual-Axis Indexing, and Time-Travel for Agent Memory** (*The VLDB Journal*).

## Key Features
- **Universal Bi-Temporal Splicing Algebra (`src/algebra.rs`)**: SQL:2011-inspired non-destructive interval splicing (`BitemporalUpdate`) handling Cases A–E with Cover-set duplicate deduplication.
- **Dual-Axis Spatial-Segment Index (`src/index/`)**: Tier 1 DRAM per-key augmented valid-time segment tree, Tier 2a bounded 2D R\*-Tree + RocksDB (16 KB data blocks, 10-bit Bloom filter, LZ4 compression), and Tier 2b open-valid 1D B$^+$-Tree.
- **Serializable Concurrency & ARIES Recovery (`src/tx/`)**: Canonical key-level Strict 2PL, Hybrid Logical Clocks (`src/hlc.rs`), atomic logical WAL frames with CRC32 torn-tail truncation, and epoch-based lineage DAG invalidation.
- **Open-Weights End-to-End LLM Evaluation (`eval/run_llm_e2e_eval.py`)**: Fully deterministic ($T=0.0$) evaluation using `Qwen/Qwen2.5-7B-Instruct` (4-bit NF4), `Qwen/Qwen2.5-3B-Instruct` (FP16), and `BAAI/bge-large-en-v1.5` with frozen judge hash (`eval/judge.sha256`).

## Archived Verified Results (`results/`)

All headline numbers reported in the manuscript are archived directly in `results/*.json` (measured on a 64-core Intel Xeon Platinum 8575C `ecs.c8i.16xlarge` testbed and Google Colab Tesla T4 GPU):

| Manuscript Item | Binary / Script | Archived Output | Headline Verified Result |
| :--- | :--- | :--- | :--- |
| Invariant Audit (P1–P5) | `pbt_verify` / `cargo test --features pbt-full` | `results/pbt_audit.json` | 1,000,000 64-thread txs; **0** P1 violations, **0** deadlocks |
| Table 3 (PIT Accuracy) | `bench_pit_accuracy` | `results/exp1_pit_accuracy.json` | **100.0%** Macro-F1 (Neo4j 30.1%, Zep/Graphiti 75.8%) |
| Figure 3 (LLM Hallucination) | `eval/run_llm_e2e_eval.py` | `results/exp1_agent_eval.json` | **0.0%** (0/125) on Qwen2.5-7B/3B (vs. 56–100% baselines) |
| Figure 4 & Table 2 (Indexing) | `bench_indexing_scale` | `results/exp2_indexing_scale.json` | 1M cold `AS OF` P95 **0.024 ms** / **0.80 pg** (**3,388×** vs. R\*) |
| Figure 5 (Concurrency) | `bench_concurrency` | `results/exp3_concurrency.json` | **381.4K ops/s** (16T, 50% late); **0** 2PL vs. **4** SI write-skew |
| Tables 4 & 5 (Storage & WAL) | `bench_storage_wal` (`rocksdb-backend`) | `results/exp4_storage_wal.json` | 10M RocksDB **302.8 MB** (**13.4×** vs. append); 1M WAL **3.902 s** |

## Quick Start

### 1. Build & Verify Invariants (P1–P5)
```bash
cargo test --release --features pbt-full
```

### 2. Run Full System Benchmarks (with RocksDB Backend)
```bash
cargo build --release --bins --features rocksdb-backend
bash scripts/reproduce_all.sh
```

### 3. Run Open-Weights End-to-End LLM Evaluation (GPU)
```bash
pip install -r requirements.txt
python3 eval/run_llm_e2e_eval.py --out results/exp1_agent_eval.json
```

### 4. Validate Archived Results Schema
```bash
python3 scripts/validate_results.py results/
```

### 5. Dockerized Reproduction
```bash
docker build -t bi-srtree-artifact .
docker run --rm -v $(pwd)/results:/workspace/results bi-srtree-artifact
```

## Documentation & Citation
- Repository structure: [TREE_LIST.md](TREE_LIST.md)
- ACM/IEEE 4-Badge evaluation checklist: [ARTIFACT_EVALUATION.md](ARTIFACT_EVALUATION.md)
- Citation metadata: [CITATION.cff](CITATION.cff)
- License: [Apache-2.0](LICENSE)
