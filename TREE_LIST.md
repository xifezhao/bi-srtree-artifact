# Bi-SRTree Artifact Repository Tree List

This repository implements the complete experimental artifact for **"Serializable Bi-Temporal Knowledge Graph Evolution: Interval Splicing Algebra, Dual-Axis Indexing, and Time-Travel for Agent Memory"** (*The VLDB Journal*), structured to satisfy all four **ACM / IEEE Artifact Evaluation Badges**:
- **Artifacts Available**: Permanent archival layout, `LICENSE`, `CITATION.cff`, `README.md`, and deterministic Zenodo-ready packaging.
- **Artifacts Evaluated – Functional**: Self-contained Rust engine + Python evaluation harness, `Dockerfile`, and automated `cargo test` / `pytest` verification suites.
- **Artifacts Evaluated – Reusable**: Modular crate/package separation, pinned dependencies (`Cargo.toml`, `requirements.txt`), CLI flags, and structured JSON/CSV result schemas.
- **Results Reproduced**: End-to-end automated scripts (`scripts/reproduce_all.sh`) reproducing all tables (`tab:pit_accuracy`, `tab:storage_bloat`, `tab:recovery_time`), figures (`fig:hallucination_rate`, `fig:indexing_perf`, `fig:concurrency_throughput`), and property-based invariants (`P1`–`P5`).

```text
bi-srtree-artifact/
├── README.md                           # Artifact overview, 4-badge checklist, quickstart & Colab guide
├── TREE_LIST.md                        # Complete architectural tree list & module mapping
├── ARTIFACT_EVALUATION.md              # Detailed ACM/IEEE 4-badge verification & claims-to-scripts mapping
├── CITATION.cff                        # Machine-readable citation metadata (CFF 1.2.0)
├── LICENSE                             # Apache-2.0 open-source license
├── Dockerfile                          # Reproducible x86_64/arm64 build & runtime container (Rust 1.82+, Python 3.10+)
├── Makefile                            # Unified targets: build, test, pbt-full, bench-all, figures, clean
├── Cargo.toml                          # Rust workspace & pinned dependencies (bincode, crc32fast, rand, proptest, etc.)
├── requirements.txt                    # Pinned Python dependencies (numpy, scipy, torch, sentence-transformers, matplotlib)
│
├── src/                                # Rust Bi-SRTree Engine & Baselines (~core engine)
│   ├── lib.rs                          # Crate root exporting public bi-temporal engine API
│   ├── model.rs                        # TimePoint (-inf/+inf), ConflictKey (u, r), EdgeVersion, Rect2D
│   ├── hlc.rs                          # 64-bit Hybrid Logical Clock (48-bit physical + 16-bit logical counter)
│   ├── algebra.rs                      # Five-case taxonomy & BitemporalUpdate + DecomposeDisjoint + Cover-set
│   ├── index/
│   │   ├── mod.rs                      # Dual-axis Bi-SRTree coordinator & disk-page I/O instrumentation
│   │   ├── tier1.rs                    # DRAM per-key augmented interval/segment B-tree (fanout 32)
│   │   ├── tier2_rtree.rs              # Page-backed strictly finite 2D R*-Tree (Tier 2a, no T_max inflation)
│   │   ├── tier2_btree.rs              # Page-backed 1D B+-Tree for closed open-valid records (Tier 2b)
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
│   │   ├── inplace_crud.rs             # In-place CRUD property graph baseline (Neo4j semantics)
│   │   └── single_temporal.rs          # Single-temporal KG invalidation baseline (Zep/Graphiti semantics)
│   └── bin/
│       ├── chrono_gen.rs               # ChronoSynthetics 10M-event Zipfian/late/dup workload generator
│       ├── bench_pit_accuracy.rs       # Exp 1a: Storage-layer Point-in-Time Precision/Recall benchmark
│       ├── bench_indexing_scale.rs     # Exp 2: 1M-10M scaling, P50/P95/P99 latency & page-read counters
│       ├── bench_concurrency.rs        # Exp 3: Out-of-order lateness, 1-64 thread Zipfian scaling & RW mix
│       ├── bench_storage_wal.rs        # Exp 4: Cover-set/coalescing bloat & SIGKILL/torn-WAL crash recovery
│       └── pbt_verify.rs               # Randomized oracle M_ref & concurrent 10^7-tx P1-P5 invariant auditor
│
├── tests/                              # Automated Rust unit & property-based integration tests
│   └── pbt_invariants.rs               # P1 (Disjointness), P2 (Oracle), P3 (Non-bloat), P4 (Coalesce), P5 (Lineage)
│
├── eval/                               # Python Downstream Agent & Embedding Retrieval Evaluation
│   ├── __init__.py
│   ├── datasets.py                     # Multi-session temporal dialogue benchmark loader (LoCoMo/LongMemEval/BEAM)
│   ├── backends.py                     # Python wrappers for Bi-SRTree, Zep/Graphiti, Neo4j-CRUD, Pgvector (BGE-large)
│   ├── run_agent_eval.py               # Exp 1b: Downstream temporal hallucination & retrieval precision evaluation
│   └── judge.sha256                    # Pinned SHA-256 hash of fixed evaluation prompt template
│
├── scripts/                            # Automated Reproduction & Plotting Scripts
│   ├── reproduce_all.sh                # Master script executing all tests, benchmarks, and figure generation
│   ├── run_sys_bench.sh                # Runs Exp 1a, Exp 2, Exp 3, Exp 4 and writes JSON/CSV to results/
│   ├── bench_pit_accuracy.sh           # Standalone wrapper for Table 2 (PIT Accuracy)
│   ├── bench_indexing_scale.sh         # Standalone wrapper for Figure 5 (Bi-SRTree Indexing)
│   ├── bench_storage_wal.sh            # Standalone wrapper for Tables 3 & 4 (Bloat & WAL Recovery)
│   ├── colab_runner.py                 # Automated Google Colab execution & artifact collection script
│   └── validate_results.py             # Schema & invariant validator for generated JSON results
│
├── data/                               # Generated or downloaded benchmark workloads (gitignored binaries)
│   └── .gitkeep
└── results/                            # Structured JSON/CSV outputs & summary tables
    └── .gitkeep
```
