#!/usr/bin/env python3
"""
Lightweight CPU-only retrieval contradiction smoke test (no LLM inference).
For the full end-to-end GPU LLM evaluation reported in Figure 3 and
results/exp1_agent_eval.json, run `eval/run_llm_e2e_eval.py`.
"""

import argparse
import hashlib
import json
from collections import defaultdict
from pathlib import Path

from eval.backends import (
    BiSRTreeMemory,
    Neo4jCrudMemory,
    PgvectorFlatMemory,
    ZepGraphitiMemory,
)
from eval.datasets import generate_benchmark_episodes

JUDGE_PROMPT_TEMPLATE = (
    "Given retrieved memory facts {context}, answer the temporal query: {question}. "
    "Return the exact value without blending superseded assertions."
)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--entities", type=int, default=25)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--late-ratio", type=float, default=0.25)
    parser.add_argument("--use-bge", action="store_true", help="Use BAAI/bge-large-en-v1.5 on GPU/CPU")
    parser.add_argument("--out", default="results/exp1_retrieval_smoke.json")
    args = parser.parse_args()

    prompt_hash = hashlib.sha256(JUDGE_PROMPT_TEMPLATE.encode("utf-8")).hexdigest()

    bge_model = None
    if args.use_bge:
        try:
            import torch
            from sentence_transformers import SentenceTransformer

            device = "cuda" if torch.cuda.is_available() else "cpu"
            print(f"Loading BAAI/bge-large-en-v1.5 on {device}...")
            bge_model = SentenceTransformer("BAAI/bge-large-en-v1.5", device=device)
        except Exception as exc:
            print(f"Warning: could not load BGE model ({exc}), using lexical fallback.")

    k_levels = (1, 2, 4, 8, 16)
    events, queries = generate_benchmark_episodes(
        num_entities=args.entities, k_levels=k_levels, late_ratio=args.late_ratio, seed=args.seed
    )

    backends = {
        "Bi-SRTree (Ours)": BiSRTreeMemory(),
        "Zep / Graphiti": ZepGraphitiMemory(),
        "Neo4j (CRUD)": Neo4jCrudMemory(),
        "Pgvector (Flat)": PgvectorFlatMemory(model=bge_model, top_k=5),
    }

    # Replay ingestion chronologically by x_seq
    events_by_x = sorted(events, key=lambda e: e.x_seq)
    queries_by_x = defaultdict(list)
    for q in queries:
        queries_by_x[q.t_x].append(q)

    # Stats: backend -> k_upd -> [hallucinations, total]
    stats = {b: {k: [0, 0] for k in k_levels} for b in backends}

    for ev in events_by_x:
        for b in backends.values():
            b.ingest(ev)
        if ev.x_seq in queries_by_x:
            if isinstance(backends["Pgvector (Flat)"], PgvectorFlatMemory):
                backends["Pgvector (Flat)"].build_index()
            for q in queries_by_x[ev.x_seq]:
                for bname, b in backends.items():
                    retrieved = b.retrieve(q)
                    # A temporal hallucination occurs if retrieval misses ground truth OR
                    # returns superseded values alongside ground truth (contradiction leakage).
                    is_exact = (len(retrieved) == 1 and retrieved[0] == q.ground_truth_value)
                    has_contradiction = any(v in q.superseded_values for v in retrieved)
                    hallucinated = (not is_exact) or has_contradiction
                    stats[bname][q.k_upd][1] += 1
                    if hallucinated:
                        stats[bname][q.k_upd][0] += 1

    summary = {}
    for bname, kmap in stats.items():
        summary[bname] = {}
        for k in k_levels:
            h, tot = kmap[k]
            rate = round(100.0 * h / max(tot, 1), 2)
            summary[bname][str(k)] = {"hallucination_pct": rate, "errors": h, "total": tot}

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(
        json.dumps(
            {
                "mode": "retrieval_only_smoke_test",
                "seed": args.seed,
                "late_ratio": args.late_ratio,
                "bge_enabled": bge_model is not None,
                "results": summary,
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    print(f"Exp 1b Agent Eval saved to {out_path}")
    for bname, kmap in summary.items():
        row = " | ".join(f"k={k}: {kmap[str(k)]['hallucination_pct']:5.1f}%" for k in k_levels)
        print(f"{bname:20s} | {row}")


if __name__ == "__main__":
    main()
