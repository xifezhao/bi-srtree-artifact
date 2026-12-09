#!/usr/bin/env python3
"""
Real database baseline benchmark driver connecting to live Docker containers:
- Neo4j v5.23 (In-Place CRUD over Bolt)
- PostgreSQL 16 + pgvector (HNSW vector index + composite B+-Tree on (u, r, v_s, v_e))

Measures real ingestion throughput and Point-in-Time (AS OF) Precision/Recall
against the identical mixed evolution workload (delta_late = 0.25).
"""

import argparse
import json
import random
import time
from pathlib import Path
from typing import Dict, List, Optional, Tuple

T_MAX = 10**12


def generate_workload(events: int = 5000, keys: int = 200, late: float = 0.25, seed: int = 42):
    rng = random.Random(seed)
    last_vs = [0] * keys
    stream = []
    oracle: List[Tuple[int, int, int, int, int]] = []  # (u, val, vs, ve, xs)

    for i in range(1, events + 1):
        u = rng.randrange(keys)
        val = i + 100
        if rng.random() < late and last_vs[u] > 20:
            vs = rng.randrange(0, last_vs[u] - 5)
            ve = vs + rng.randrange(2, 15)
        else:
            vs = last_vs[u] + rng.randrange(5, 20)
            last_vs[u] = vs
            ve = T_MAX
        stream.append((u, 1, val, vs, ve, i))
        oracle.append((u, val, vs, ve, i))
    return stream, oracle, last_vs


def oracle_lookup(oracle, u: int, tv: int, tx: int) -> Optional[int]:
    best_x = -1
    best_v = None
    for ou, oval, ovs, ove, oxs in oracle:
        if ou == u and oxs <= tx and ovs <= tv < ove and oxs > best_x:
            best_x = oxs
            best_v = oval
    return best_v


def bench_neo4j(uri: str, user: str, password: str, stream, queries) -> Dict:
    from neo4j import GraphDatabase

    driver = GraphDatabase.driver(uri, auth=(user, password))
    with driver.session() as s:
        s.run("MATCH (n) DETACH DELETE n")
        s.run("CREATE INDEX entity_uid IF NOT EXISTS FOR (e:Entity) ON (e.uid)")

        t0 = time.perf_counter()
        for u, r, val, vs, ve, xs in stream:
            s.run(
                "MERGE (a:Entity {uid: $u}) "
                "MERGE (a)-[rel:FACT {rel_id: $r}]->(a) "
                "SET rel.val = $val, rel.v_s = $vs, rel.v_e = $ve, rel.x_s = $xs",
                u=u, r=r, val=val, vs=vs, ve=ve, xs=xs,
            )
        dt = time.perf_counter() - t0
        ingest_ops_s = len(stream) / dt

        metrics = {}
        for cls_name, q_list in queries.items():
            tp = fp = fn = 0
            for u, tv, tx, exp in q_list:
                rec = s.run(
                    "MATCH (:Entity {uid: $u})-[rel:FACT {rel_id: 1}]->() "
                    "WHERE rel.v_s <= $tv AND $tv < rel.v_e AND rel.x_s <= $tx "
                    "RETURN rel.val AS val LIMIT 1",
                    u=u, tv=tv, tx=tx,
                ).single()
                got = rec["val"] if rec else None
                if got is not None and got == exp:
                    tp += 1
                elif got is not None and exp is not None:
                    fp += 1
                    fn += 1
                elif got is not None:
                    fp += 1
                elif exp is not None:
                    fn += 1
            p = 100.0 if (tp + fp == 0) else 100.0 * tp / (tp + fp)
            r_val = 100.0 if (tp + fn == 0) else 100.0 * tp / (tp + fn)
            metrics[cls_name] = {"precision": round(p, 1), "recall": round(r_val, 1)}

    driver.close()
    return {"ingest_ops_s": round(ingest_ops_s, 1), "pit_metrics": metrics}


def bench_pgvector(dsn: str, stream, queries) -> Dict:
    import numpy as np
    import psycopg

    with psycopg.connect(dsn, autocommit=True) as conn:
        conn.execute("CREATE EXTENSION IF NOT EXISTS vector")
        conn.execute("DROP TABLE IF EXISTS fact_memory")
        conn.execute(
            """
            CREATE TABLE fact_memory (
                id SERIAL PRIMARY KEY,
                u BIGINT NOT NULL,
                r INT NOT NULL,
                val BIGINT NOT NULL,
                v_s BIGINT NOT NULL,
                v_e BIGINT NOT NULL,
                x_s BIGINT NOT NULL,
                emb vector(64) NOT NULL
            )
            """
        )
        conn.execute("CREATE INDEX idx_fact_key_vt ON fact_memory (u, r, v_s, v_e)")
        conn.execute("CREATE INDEX idx_fact_emb ON fact_memory USING hnsw (emb vector_cosine_ops)")

        rng = np.random.default_rng(42)
        base_vecs = {u: rng.normal(size=64).astype(np.float32) for u in range(256)}
        for k in base_vecs:
            base_vecs[k] /= np.linalg.norm(base_vecs[k])

        t0 = time.perf_counter()
        with conn.cursor() as cur:
            for u, r, val, vs, ve, xs in stream:
                vec = base_vecs[u % 256] + 0.05 * rng.normal(size=64).astype(np.float32)
                vec /= np.linalg.norm(vec)
                vec_str = "[" + ",".join(f"{x:.5f}" for x in vec) + "]"
                cur.execute(
                    "INSERT INTO fact_memory (u, r, val, v_s, v_e, x_s, emb) VALUES (%s,%s,%s,%s,%s,%s,%s)",
                    (u, r, val, vs, ve, xs, vec_str),
                )
        dt = time.perf_counter() - t0
        ingest_ops_s = len(stream) / dt

        metrics = {}
        with conn.cursor() as cur:
            for cls_name, q_list in queries.items():
                tp = fp = fn = 0
                for u, tv, tx, exp in q_list:
                    qvec = base_vecs[u % 256]
                    qvec_str = "[" + ",".join(f"{x:.5f}" for x in qvec) + "]"
                    cur.execute(
                        """
                        SELECT val FROM fact_memory
                        WHERE v_s <= %s AND %s < v_e AND x_s <= %s
                        ORDER BY emb <=> %s::vector
                        LIMIT 3
                        """,
                        (tv, tv, tx, qvec_str),
                    )
                    rows = [row[0] for row in cur.fetchall()]
                    if exp in rows:
                        tp += 1
                        fp += max(0, len(rows) - 1)
                    else:
                        fp += len(rows)
                        if exp is not None:
                            fn += 1
                p = 100.0 if (tp + fp == 0) else 100.0 * tp / (tp + fp)
                r_val = 100.0 if (tp + fn == 0) else 100.0 * tp / (tp + fn)
                metrics[cls_name] = {"precision": round(p, 1), "recall": round(r_val, 1)}

    return {"ingest_ops_s": round(ingest_ops_s, 1), "pit_metrics": metrics}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--events", type=int, default=2000)
    parser.add_argument("--keys", type=int, default=200)
    parser.add_argument("--queries", type=int, default=300)
    parser.add_argument("--neo4j-uri", default="bolt://localhost:7687")
    parser.add_argument("--neo4j-user", default="neo4j")
    parser.add_argument("--neo4j-pass", default="bisrtree_bench_pass")
    parser.add_argument("--pg-dsn", default="postgresql://postgres:bisrtree_bench_pass@localhost:5432/bisrtree_eval")
    parser.add_argument("--out", default="results/real_db_baselines.json")
    args = parser.parse_args()

    stream, oracle, last_vs = generate_workload(args.events, args.keys, late=0.25, seed=42)
    rng = random.Random(42)
    t_now_v = max(last_vs) + 10
    t_now_x = len(stream) + 10

    queries = {"current": [], "retroactive": [], "epistemic": []}
    for _ in range(args.queries):
        u = rng.randrange(args.keys)
        queries["current"].append((u, t_now_v, t_now_x, oracle_lookup(oracle, u, t_now_v, t_now_x)))
        tv_r = rng.randrange(0, max(10, last_vs[u]))
        queries["retroactive"].append((u, tv_r, t_now_x, oracle_lookup(oracle, u, tv_r, t_now_x)))
        ev = rng.choice(stream)
        queries["epistemic"].append((ev[0], ev[3] + 1, ev[5] + 1, oracle_lookup(oracle, ev[0], ev[3] + 1, ev[5] + 1)))

    report = {}
    try:
        report["neo4j_5_23"] = bench_neo4j(args.neo4j_uri, args.neo4j_user, args.neo4j_pass, stream, queries)
        print("Neo4j 5.23:", report["neo4j_5_23"])
    except Exception as exc:
        report["neo4j_5_23_error"] = str(exc)
        print("Neo4j skipped/error:", exc)

    try:
        report["pgvector_pg16"] = bench_pgvector(args.pg_dsn, stream, queries)
        print("Pgvector PG16:", report["pgvector_pg16"])
    except Exception as exc:
        report["pgvector_pg16_error"] = str(exc)
        print("Pgvector skipped/error:", exc)

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
