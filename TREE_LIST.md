# Bi-SRTree Artifact Repository Tree List

This repository contains the research artifact accompanying **"Serializable Bi-Temporal Knowledge Graph Evolution: Interval Splicing Algebra, Dual-Axis Indexing, and Time-Travel for Agent Memory"** (*The VLDB Journal*, prepared for artifact evaluation).

```text
bi-srtree-artifact/
├── README.md                           # Overview, transparency disclosures, quickstart & verified results
├── TREE_LIST.md                        # Repository layout & module mapping
├── ARTIFACT_EVALUATION.md              # Self-assessed artifact evaluation checklist & claims mapping
├── CITATION.cff                        # Machine-readable citation metadata (CFF 1.2.0)
├── LICENSE                             # Full verbatim Apache License, Version 2.0
├── Dockerfile                          # Reproducible container (rust:1.83.0-bookworm + rocksdb-backend)
├── docker-compose.yml                  # Optional Neo4j 5.23 + PostgreSQL 16/pgvector container baselines
├── Makefile                            # Targets: build, test, pbt-full, bench-all, eval-llm, smoke, validate, clean
├── Cargo.toml                          # Rust crate manifest (features: pbt-full, rocksdb-backend)
├── Cargo.lock                          # Locked Rust dependency tree (117 crates)
├── requirements.txt                    # Exact-pinned Python dependencies (==)
├── .gitignore                          # Excludes target/, data/, __pycache__ (tracks Cargo.lock)
│
├── src/                                # Rust Bi-SRTree Engine & In-Memory Algebraic Proxies
│   ├── lib.rs                          # Crate root exporting public bi-temporal engine API
│   ├── model.rs                        # TimePoint (-inf/+inf), ConflictKey (u, r), EdgeVersion, Rect2D
│   ├── hlc.rs                          # 64-bit Hybrid Logical Clock (48-bit physical + 16-bit logical counter)
│   ├── algebra.rs                      # Five-case taxonomy & BitemporalUpdate + DecomposeDisjoint + Cover-set
│   ├── index/
│   │   ├── mod.rs                      # Dual-axis Bi-SRTree coordinator & disk-page I/O instrumentation
│   │   ├── tier1.rs                    # DRAM per-key augmented interval/segment B-tree (fanout 32)
│   │   ├── tier2_rtree.rs              # Page-backed strictly finite 2D R*-Tree (Tier 2a, no T_max inflation)
│   │   ├── tier2_btree.rs              # Page-backed 1D B+-Tree for closed open-valid records (Tier 2b)
│   │   ├── rocksdb_store.rs            # Optional RocksDB Tier 2 store (16KB blocks, 10-bit Bloom, LZ4)
│   │   ├── compaction.rs               # Background valid-time & transaction-time rectangular coalescing
│   │   └── router.rs                   # Cost-based query router & lock-free historical AS OF snapshots
│   ├── tx/
│   │   ├── mod.rs                      # Transaction & epoch coordinator
│   │   ├── lock_manager.rs             # 4,096 striped key-hash Strict 2PL + canonical multi-key ordering + SI mode
│   │   ├── wal.rs                      # Logical splice-frame WAL, CRC32 checksums, CheckpointLSN & ARIES recovery
│   │   └── lineage.rs                  # Key-level temporal epochs & fail-closed cascading lineage DAG invalidation
│   ├── baselines/
│   │   ├── mod.rs                      # Common StorageBackend trait for apples-to-apples benchmarking
│   │   ├── monolithic_rtree.rs         # Standard 2D R*-Tree baseline with T_max sentinel (MBR inflation)
│   │   ├── btree_1d.rs                 # Composite 1D B+-Tree ordered on (key, v_s)
│   │   ├── append_only.rs              # Append-only event sourcing log with partition replay
│   │   ├── inplace_crud.rs             # In-Place CRUD Proxy (Neo4j-style in-memory semantics)
│   │   └── single_temporal.rs          # Single-Temporal Edge Proxy (Graphiti-style in-memory semantics)
│   └── bin/
│       ├── chrono_gen.rs               # ChronoSynthetics 10M-event Zipfian/late/dup workload generator
│       ├── bench_pit_accuracy.rs       # Exp 1a: Storage-layer Point-in-Time Precision/Recall (Table 3)
│       ├── bench_indexing_scale.rs     # Exp 2: 200K-1M scaling, P50/P95/P99 latency & page reads (Fig. 4)
│       ├── bench_concurrency.rs        # Exp 3: Out-of-order lateness, 1-64T scaling, RW mix & write-skew (Fig. 5)
│       ├── bench_storage_wal.rs        # Exp 4: 10M RocksDB bloat & SIGKILL/torn-WAL recovery (Tables 4 & 5)
│       └── pbt_verify.rs               # Concurrent 1M-tx P1-P5 auditor with live deadlock watchdog
│
├── tests/                              # Automated Rust unit & property-based integration tests
│   └── pbt_invariants.rs               # P1-P5 proptest suite (64 cases default; 512 cases with --features pbt-full)
│
├── eval/                               # Python Downstream LLM & Retrieval Evaluation
│   ├── __init__.py
│   ├── datasets.py                     # Synthetic multi-session temporal benchmark generator
│   ├── backends.py                     # Python in-memory proxies + BGE-large dense vector RAG
│   ├── run_llm_e2e_eval.py             # Exp 1b: End-to-end open-weights GPU LLM evaluation (Figure 3)
│   ├── run_agent_eval.py               # Lightweight CPU retrieval-only smoke test
│   ├── real_db_bench.py                # Optional live container driver for Neo4j 5.23 & PostgreSQL 16/pgvector
│   └── judge.sha256                    # Frozen SHA-256 hash of JUDGE_PROMPT_TEMPLATE (read-only verified)
│
├── scripts/                            # Automated Reproduction & Validation Scripts
│   ├── reproduce_all.sh                # Master reproduction script (supports --skip-llm for CPU hosts)
│   ├── run_sys_bench.sh                # Runs Exp 1a, Exp 2, Exp 3, Exp 4 with rocksdb-backend
│   └── validate_results.py             # Neutral schema/provenance/hash validator (+ optional --check-claims)
│
└── results/                            # Archived Empirical JSON Outputs (with _provenance metadata)
    ├── exp1_pit_accuracy.json          # 64-core ECS Exp 1a (50K events, 10K queries/class)
    ├── exp1_agent_eval.json            # Colab Tesla T4 GPU Exp 1b (Qwen2.5-7B/3B + BGE-large, T=0.0)
    ├── exp2_indexing_scale.json        # 64-core ECS Exp 2 (200K-1M cold-disk P50/P95/P99 & page reads)
    ├── exp3_concurrency.json           # 64-core ECS Exp 3 (lateness, 1-64T scaling, 32R+32W, write-skew)
    ├── exp4_storage_wal.json           # 64-core ECS Exp 4 (10M RocksDB bloat & 100K-1M WAL recovery)
    └── pbt_audit.json                  # 64-core ECS 1M-tx 64-thread PBT invariant & deadlock audit
```
