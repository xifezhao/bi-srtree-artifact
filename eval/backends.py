"""
Memory backends for downstream agent evaluation (Exp 1b):
1. BiSRTreeMemory: Exact bi-temporal interval splicing + AS OF retrieval
2. ZepGraphitiMemory: Single-temporal edge invalidation without remainder splicing
3. Neo4jCrudMemory: In-place overwrite property graph
4. PgvectorFlatMemory: Dense BGE-large-en-v1.5 embeddings + cosine similarity + optional timestamp filter
"""

from typing import Dict, List, Optional, Tuple
import numpy as np

from eval.datasets import TemporalFactEvent, TemporalQuery

T_MAX = 10**9


class BiSRTreeMemory:
    def __init__(self):
        self.active: Dict[Tuple[str, str], List[Tuple[int, int, int, str]]] = {}
        self.closed: Dict[Tuple[str, str], List[Tuple[int, int, int, int, str]]] = {}

    def ingest(self, ev: TemporalFactEvent):
        key = (ev.entity, ev.relation)
        act = self.active.get(key, [])
        new_act = []
        cls_list = self.closed.setdefault(key, [])
        cover: List[Tuple[int, int]] = []

        for vs, ve, xs, val in act:
            if vs < ev.v_end and ev.v_start < ve:
                if val == ev.value:
                    new_act.append((vs, ve, xs, val))
                    cs, ce = max(vs, ev.v_start), min(ve, ev.v_end)
                    if cs < ce:
                        cover.append((cs, ce))
                else:
                    cls_list.append((vs, ve, xs, ev.x_seq, val))
                    if vs < ev.v_start:
                        new_act.append((vs, ev.v_start, ev.x_seq, val))
                    if ev.v_end < ve:
                        new_act.append((ev.v_end, ve, ev.x_seq, val))
            else:
                new_act.append((vs, ve, xs, val))

        # DecomposeDisjoint([v_start, v_end) \ cover)
        cover.sort()
        cur = ev.v_start
        for cs, ce in cover:
            if cs > cur:
                new_act.append((cur, cs, ev.x_seq, ev.value))
            cur = max(cur, ce)
        if cur < ev.v_end:
            new_act.append((cur, ev.v_end, ev.x_seq, ev.value))

        new_act.sort(key=lambda r: r[0])
        self.active[key] = new_act

    def retrieve(self, q: TemporalQuery) -> List[str]:
        key = (q.entity, q.relation)
        for vs, ve, xs, val in self.active.get(key, []):
            if vs <= q.t_v < ve and xs <= q.t_x:
                return [val]
        for vs, ve, xs, xe, val in self.closed.get(key, []):
            if vs <= q.t_v < ve and xs <= q.t_x < xe:
                return [val]
        return []


class ZepGraphitiMemory:
    def __init__(self):
        self.edges: Dict[Tuple[str, str], List[List]] = {}

    def ingest(self, ev: TemporalFactEvent):
        key = (ev.entity, ev.relation)
        lst = self.edges.setdefault(key, [])
        for rec in lst:
            # rec = [vs, ve, xs, xe, val]
            if rec[3] == T_MAX and rec[0] < ev.v_end and ev.v_start < rec[1]:
                rec[3] = ev.x_seq
                if ev.v_start > rec[0] and rec[1] == T_MAX:
                    rec[1] = ev.v_start
        lst.append([ev.v_start, ev.v_end, ev.x_seq, T_MAX, ev.value])

    def retrieve(self, q: TemporalQuery) -> List[str]:
        key = (q.entity, q.relation)
        hits = []
        for vs, ve, xs, xe, val in self.edges.get(key, []):
            if vs <= q.t_v < ve and xs <= q.t_x < xe:
                hits.append((xs, val))
        if not hits:
            return []
        hits.sort(reverse=True)
        return [hits[0][1]]


class Neo4jCrudMemory:
    def __init__(self):
        self.edges: Dict[Tuple[str, str], Tuple[int, int, int, str]] = {}

    def ingest(self, ev: TemporalFactEvent):
        self.edges[(ev.entity, ev.relation)] = (ev.v_start, ev.v_end, ev.x_seq, ev.value)

    def retrieve(self, q: TemporalQuery) -> List[str]:
        rec = self.edges.get((q.entity, q.relation))
        if not rec:
            return []
        vs, ve, xs, val = rec
        if vs <= q.t_v < ve and xs <= q.t_x:
            return [val]
        return [val]  # in-place CRUD returns current value even for historical probes


class PgvectorFlatMemory:
    def __init__(self, model=None, top_k: int = 5):
        self.model = model
        self.top_k = top_k
        self.records: List[Tuple[TemporalFactEvent, Optional[np.ndarray]]] = []
        self._pending_texts: List[TemporalFactEvent] = []

    def ingest(self, ev: TemporalFactEvent):
        self._pending_texts.append(ev)

    def build_index(self):
        if not self._pending_texts:
            return
        if self.model is not None:
            texts = [e.text for e in self._pending_texts]
            embs = self.model.encode(texts, batch_size=64, normalize_embeddings=True, show_progress_bar=False)
            for e, emb in zip(self._pending_texts, embs):
                self.records.append((e, emb))
        else:
            for e in self._pending_texts:
                self.records.append((e, None))
        self._pending_texts.clear()

    def retrieve(self, q: TemporalQuery) -> List[str]:
        # Filter by valid-time range & transaction time <= t_x, then rank by dense similarity
        cands = [
            (e, emb)
            for e, emb in self.records
            if e.x_seq <= q.t_x and e.v_start <= q.t_v < e.v_end
        ]
        if not cands:
            return []
        if self.model is not None:
            q_emb = self.model.encode([q.question], normalize_embeddings=True, show_progress_bar=False)[0]
            scored = [(float(np.dot(q_emb, emb)), e.value) for e, emb in cands]
            scored.sort(key=lambda x: x[0], reverse=True)
            return [val for _, val in scored[: self.top_k]]
        # Lexical fallback if no GPU/model
        scored = []
        for e, _ in cands:
            score = (2.0 if e.entity in q.question else 0.0) + (1.0 if e.relation in q.question else 0.0)
            scored.append((score, e.value))
        scored.sort(key=lambda x: x[0], reverse=True)
        return [val for _, val in scored[: self.top_k]]
