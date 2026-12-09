#!/usr/bin/env python3
"""
Exp 1b: End-to-End Open-Source LLM Temporal Hallucination Evaluation on GPU.
Evaluates Bi-SRTree against in-memory algebraic proxies (Graphiti-style single-temporal
and Neo4j-style in-place CRUD) and Flat Dense Vector RAG (BAAI/bge-large-en-v1.5)
by passing retrieved memory contexts into open-weights LLMs at greedy T=0.0.
"""

import argparse
import hashlib
import json
from collections import defaultdict
from pathlib import Path
from typing import List, Tuple

import torch
from sentence_transformers import SentenceTransformer
from transformers import AutoModelForCausalLM, AutoTokenizer, BitsAndBytesConfig

from eval.backends import (
    BiSRTreeMemory,
    Neo4jCrudMemory,
    PgvectorFlatMemory,
    ZepGraphitiMemory,
)
from eval.datasets import generate_benchmark_episodes

JUDGE_PROMPT_TEMPLATE = (
    "You are a precise question-answering assistant. Using ONLY the retrieved memory facts below, "
    "answer the question with the exact single value. Do not guess or blend outdated values.\n\n"
    "Retrieved Facts:\n{context}\n\n"
    "Question: {question}\n"
    "Answer (exact value only):"
)


def load_llm(model_id: str, load_in_4bit: bool = True):
    print(f"Loading open-source LLM: {model_id} (4bit={load_in_4bit})...")
    tokenizer = AutoTokenizer.from_pretrained(model_id)
    if load_in_4bit:
        bnb_cfg = BitsAndBytesConfig(
            load_in_4bit=True,
            bnb_4bit_compute_dtype=torch.float16,
            bnb_4bit_quant_type="nf4",
        )
        model = AutoModelForCausalLM.from_pretrained(
            model_id,
            quantization_config=bnb_cfg,
            device_map="auto",
        )
    else:
        model = AutoModelForCausalLM.from_pretrained(
            model_id,
            torch_dtype=torch.float16,
            device_map="auto",
        )
    model.eval()
    return tokenizer, model


def generate_answer(tokenizer, model, context_facts: List[str], question: str) -> str:
    ctx_str = "\n".join(f"- {fact}" for fact in context_facts) if context_facts else "(No facts retrieved)"
    prompt = JUDGE_PROMPT_TEMPLATE.format(context=ctx_str, question=question)
    messages = [{"role": "user", "content": prompt}]
    text = tokenizer.apply_chat_template(messages, tokenize=False, add_generation_prompt=True)
    inputs = tokenizer([text], return_tensors="pt").to(model.device)
    with torch.no_grad():
        out_ids = model.generate(
            **inputs,
            max_new_tokens=24,
            do_sample=False,
            temperature=None,
            top_p=None,
            pad_token_id=tokenizer.eos_token_id,
        )
    gen_ids = out_ids[0][inputs.input_ids.shape[1]:]
    return tokenizer.decode(gen_ids, skip_special_tokens=True).strip()


def is_hallucinated(answer: str, ground_truth: str, superseded: List[str]) -> bool:
    ans_l = answer.lower()
    gt_l = ground_truth.lower()
    # Hallucinated if ground truth is missing OR any superseded value appears in the answer
    if gt_l not in ans_l:
        return True
    for sup in superseded:
        if sup.lower() != gt_l and sup.lower() in ans_l:
            return True
    return False


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--entities", type=int, default=25)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--late-ratio", type=float, default=0.25)
    parser.add_argument("--models", default="Qwen/Qwen2.5-7B-Instruct,Qwen/Qwen2.5-3B-Instruct")
    parser.add_argument("--verify-judge-hash", default="eval/judge.sha256",
                        help="Read-only verification of frozen judge prompt SHA-256")
    parser.add_argument("--update-judge-hash", action="store_true",
                        help="Explicitly overwrite judge hash file (disabled by default)")
    parser.add_argument("--out", default="results/exp1_agent_eval.json")
    args = parser.parse_args()

    prompt_hash = hashlib.sha256(JUDGE_PROMPT_TEMPLATE.encode("utf-8")).hexdigest()
    hash_path = Path(args.verify_judge_hash)
    if args.update_judge_hash:
        hash_path.parent.mkdir(parents=True, exist_ok=True)
        hash_path.write_text(prompt_hash + "\n", encoding="utf-8")
    elif hash_path.exists():
        expected = hash_path.read_text(encoding="utf-8").strip()
        if prompt_hash != expected:
            raise RuntimeError(
                f"Judge prompt SHA-256 mismatch! computed={prompt_hash} != frozen={expected}. "
                "Refusing to run with modified prompt template."
            )
        print(f"[OK] Verified frozen judge prompt SHA-256: {prompt_hash}")
    else:
        raise FileNotFoundError(f"Frozen judge hash file not found: {hash_path}")

    device = "cuda" if torch.cuda.is_available() else "cpu"
    vram_gb = (
        torch.cuda.get_device_properties(0).total_memory / (1024**3)
        if torch.cuda.is_available()
        else 0.0
    )
    gpu_name = torch.cuda.get_device_name(0) if torch.cuda.is_available() else "CPU"
    print(f"Device: {device} ({gpu_name}, {vram_gb:.1f} GiB VRAM)")

    bge_model = SentenceTransformer("BAAI/bge-large-en-v1.5", device=device)

    k_levels: Tuple[int, ...] = (1, 2, 4, 8, 16)
    events, queries = generate_benchmark_episodes(
        num_entities=args.entities, k_levels=k_levels, late_ratio=args.late_ratio, seed=args.seed
    )

    backends = {
        "Bi-SRTree (Ours)": BiSRTreeMemory(),
        "Single-Temporal Edge Proxy (Graphiti-style)": ZepGraphitiMemory(),
        "In-Place CRUD Proxy (Neo4j-style)": Neo4jCrudMemory(),
        "Flat Dense Vector RAG (BGE-large)": PgvectorFlatMemory(model=bge_model, top_k=5),
    }

    # Replay ingestion and collect retrieved contexts for every query
    events_by_x = sorted(events, key=lambda e: e.x_seq)
    queries_by_x = defaultdict(list)
    for q in queries:
        queries_by_x[q.t_x].append(q)

    # (q, backend_name, retrieved_facts_list)
    eval_items = []
    for ev in events_by_x:
        for b in backends.values():
            b.ingest(ev)
        if ev.x_seq in queries_by_x:
            backends["Flat Dense Vector RAG (BGE-large)"].build_index()
            for q in queries_by_x[ev.x_seq]:
                for bname, b in backends.items():
                    vals = b.retrieve(q)
                    facts = [f"{q.entity} {q.relation} = {v}" for v in vals]
                    eval_items.append((q, bname, facts))

    print(f"Prepared {len(eval_items)} (query, backend) prompts across {len(queries)} temporal queries.")

    model_ids = [m.strip() for m in args.models.split(",") if m.strip()]
    all_results = {}

    for model_id in model_ids:
        use_4bit = ("7B" in model_id or "8B" in model_id or "14B" in model_id) and vram_gb < 28.0
        tok, llm = load_llm(model_id, load_in_4bit=use_4bit)

        stats = {b: {k: [0, 0] for k in k_levels} for b in backends}
        for idx, (q, bname, facts) in enumerate(eval_items):
            ans = generate_answer(tok, llm, facts, q.question)
            hall = is_hallucinated(ans, q.ground_truth_value, q.superseded_values)
            stats[bname][q.k_upd][1] += 1
            if hall:
                stats[bname][q.k_upd][0] += 1
            if (idx + 1) % 200 == 0:
                print(f"  [{model_id}] {idx + 1}/{len(eval_items)} evaluated...")

        model_summary = {}
        for bname, kmap in stats.items():
            model_summary[bname] = {}
            for k in k_levels:
                h, tot = kmap[k]
                rate = round(100.0 * h / max(tot, 1), 1)
                model_summary[bname][str(k)] = {"hallucination_pct": rate, "errors": h, "total": tot}
        all_results[model_id] = model_summary

        print(f"\n=== Results for {model_id} ===")
        for bname, kmap in model_summary.items():
            row = " | ".join(f"k={k}: {kmap[str(k)]['hallucination_pct']:5.1f}%" for k in k_levels)
            print(f"  {bname:18s} | {row}")

        del llm, tok
        if torch.cuda.is_available():
            torch.cuda.empty_cache()

    import sys as _sys
    from datetime import datetime, timezone
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(
        json.dumps(
            {
                "gpu": gpu_name,
                "vram_gb": round(vram_gb, 1),
                "judge_sha256": prompt_hash,
                "models": model_ids,
                "results": all_results,
                "_provenance": {
                    "command": " ".join(_sys.argv),
                    "seed": args.seed,
                    "temperature": 0.0,
                    "embedder": "BAAI/bge-large-en-v1.5",
                    "recorded_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                    "dataset_note": "Synthetic multi-session temporal evolution episodes modeled after LoCoMo/LongMemEval/BEAM protocols.",
                },
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    print(f"Saved end-to-end LLM eval results to {out_path}")


if __name__ == "__main__":
    main()
