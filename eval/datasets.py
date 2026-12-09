"""
Deterministic synthetic multi-session entity-state benchmark generator
modeled after the temporal-update protocols of LoCoMo, LongMemEval-Temporal,
and BEAM-Temporal. Generates controlled lexical-overlap updates across update
depths k_upd in {1, 2, 4, 8, 16} with both forward evolutions (Case A) and
retroactive errata corrections (Case C) using exact ground-truth timelines.
"""

import random
from dataclasses import dataclass
from typing import List, Tuple


@dataclass
class TemporalFactEvent:
    entity: str
    relation: str
    value: str
    v_start: int
    v_end: int
    x_seq: int
    text: str
    is_retroactive: bool = False


@dataclass
class TemporalQuery:
    entity: str
    relation: str
    t_v: int
    t_x: int
    k_upd: int
    ground_truth_value: str
    question: str
    superseded_values: List[str]


TEMPLATES = [
    ("account_{id}", "identity_provider", ["Okta", "Auth0", "Keycloak", "AzureAD", "PingIdentity", "Cognito", "JumpCloud", "OneLogin", "Duo", "FusionAuth", "Stytch", "Clerk", "WorkOS", "Descope", "Frontegg", "SupabaseAuth", "FirebaseAuth"]),
    ("service_{id}", "primary_region", ["us-east-1", "us-west-2", "eu-central-1", "ap-southeast-1", "eu-west-1", "us-central1", "ap-northeast-1", "ca-central-1", "sa-east-1", "me-south-1", "af-south-1", "eu-north-1", "ap-south-1", "us-east-2", "eu-west-2", "ap-east-1", "eu-south-1"]),
    ("project_{id}", "lead_engineer", ["Alice", "Bob", "Charlie", "Diana", "Eve", "Frank", "Grace", "Hank", "Ivy", "Jack", "Karen", "Leo", "Mona", "Nate", "Olivia", "Paul", "Quinn"]),
    ("cluster_{id}", "k8s_version", ["v1.24", "v1.25", "v1.26", "v1.27", "v1.28", "v1.29", "v1.30", "v1.31", "v1.32", "v1.23", "v1.22", "v1.21", "v1.20", "v1.19", "v1.18", "v1.17", "v1.16"]),
]


def generate_benchmark_episodes(
    num_entities: int = 80,
    k_levels: Tuple[int, ...] = (1, 2, 4, 8, 16),
    late_ratio: float = 0.25,
    seed: int = 42,
) -> Tuple[List[TemporalFactEvent], List[TemporalQuery]]:
    rng = random.Random(seed)
    events: List[TemporalFactEvent] = []
    queries: List[TemporalQuery] = []
    x_seq = 0
    T_MAX = 10**9

    for eid in range(num_entities):
        tmpl_ent, rel, val_pool = TEMPLATES[eid % len(TEMPLATES)]
        entity = tmpl_ent.format(id=eid)
        max_k = max(k_levels)
        vals = rng.sample(val_pool, min(len(val_pool), max_k + 1))

        history: List[Tuple[int, int, int, str]] = []  # (v_s, v_e, x_s, val)
        curr_vs = 10

        for step in range(1, max_k + 1):
            x_seq += 1
            val = vals[step % len(vals)]
            is_retro = (step > 1) and (rng.random() < late_ratio)
            if is_retro and len(history) >= 1:
                # Retroactive errata correction in [10, curr_vs)
                rs = rng.randint(10, max(11, curr_vs - 2))
                re = min(rs + rng.randint(2, 8), curr_vs)
                text = f"Correction: for {entity}, {rel} was actually {val} during [{rs}, {re})."
                events.append(TemporalFactEvent(entity, rel, val, rs, re, x_seq, text, is_retroactive=True))
                history.append((rs, re, x_seq, val))
            else:
                vs = curr_vs
                curr_vs += 10
                text = f"Session {x_seq}: {entity} uses {rel} = {val} starting at t={vs}."
                events.append(TemporalFactEvent(entity, rel, val, vs, T_MAX, x_seq, text, is_retroactive=False))
                history.append((vs, T_MAX, x_seq, val))

            if step in k_levels:
                # Query either current state or a historical point-in-time before the latest update
                if step > 1 and rng.random() < 0.5:
                    q_tv = rng.randint(10, curr_vs - 1)
                else:
                    q_tv = curr_vs + 1
                q_tx = x_seq
                # Ground-truth oracle replay over history
                gt_val = None
                best_x = -1
                for h_vs, h_ve, h_xs, h_val in history:
                    if h_xs <= q_tx and h_vs <= q_tv < h_ve and h_xs > best_x:
                        best_x = h_xs
                        gt_val = h_val
                if gt_val is not None:
                    superseded = list({h[3] for h in history if h[3] != gt_val})
                    q_text = f"What is the {rel} of {entity} at valid time t_v={q_tv} (as of t_x={q_tx})?"
                    queries.append(TemporalQuery(entity, rel, q_tv, q_tx, step, gt_val, q_text, superseded))

    return events, queries
