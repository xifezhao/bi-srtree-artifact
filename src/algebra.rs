use crate::model::{ConflictKey, EdgeVersion, EvolutionCase, TimePoint, TxId, ValueId, VersionId, T_MAX};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_VERSION_ID: AtomicU64 = AtomicU64::new(1);

#[inline]
pub fn alloc_version_id() -> VersionId {
    NEXT_VERSION_ID.fetch_add(1, Ordering::Relaxed)
}

/// Result of executing Algorithm 1 (BitemporalUpdate) on active records of key kappa.
#[derive(Debug, Clone)]
pub struct SpliceOutcome {
    pub case: EvolutionCase,
    /// Existing active records that were closed (x_e set from T_MAX to x_star).
    pub closed: Vec<EdgeVersion>,
    /// Existing active records whose t_ver was bumped (Case D, zero new versions).
    pub watermark_updated: Vec<(VersionId, TimePoint)>,
    /// Newly inserted active records (left/right remainders + uncovered segments).
    pub inserted: Vec<EdgeVersion>,
}

/// Computes [t_s, t_e) \ union(cover) where cover is a set of half-open intervals.
/// Returns maximal disjoint connected components in ascending order.
pub fn decompose_disjoint(
    t_s: TimePoint,
    t_e: TimePoint,
    cover: &[(TimePoint, TimePoint)],
) -> Vec<(TimePoint, TimePoint)> {
    if t_s >= t_e {
        return Vec::new();
    }
    if cover.is_empty() {
        return vec![(t_s, t_e)];
    }

    let mut sorted: Vec<(TimePoint, TimePoint)> = cover
        .iter()
        .filter_map(|&(a, b)| {
            let cs = a.max(t_s);
            let ce = b.min(t_e);
            if cs < ce {
                Some((cs, ce))
            } else {
                None
            }
        })
        .collect();

    if sorted.is_empty() {
        return vec![(t_s, t_e)];
    }

    sorted.sort_unstable_by_key(|&(a, b)| (a, b));

    let mut result = Vec::new();
    let mut cursor = t_s;
    for (cs, ce) in sorted {
        if cs > cursor {
            result.push((cursor, cs));
        }
        if ce > cursor {
            cursor = ce;
        }
    }
    if cursor < t_e {
        result.push((cursor, t_e));
    }
    result
}

/// Algorithm 1: BitemporalUpdate(kappa, v_in, [t_s, t_e), x_star, tx_id, enable_cover_set)
/// Operates on the active records (x_e == T_MAX) for conflict key kappa.
pub fn bitemporal_update(
    active_records: &[EdgeVersion],
    key: ConflictKey,
    v_in: ValueId,
    t_s: TimePoint,
    t_e: TimePoint,
    x_star: TimePoint,
    tx_id: TxId,
    enable_cover_set: bool,
) -> SpliceOutcome {
    assert!(t_s < t_e, "Invalid input valid-time interval [{}, {})", t_s, t_e);

    let mut overlapping: Vec<&EdgeVersion> = active_records
        .iter()
        .filter(|e| e.is_active() && e.v_s < t_e && t_s < e.v_e)
        .collect();
    overlapping.sort_unstable_by_key(|e| e.v_s);

    if overlapping.is_empty() {
        let new_rec = EdgeVersion {
            id: alloc_version_id(),
            key,
            value: v_in,
            v_s: t_s,
            v_e: t_e,
            x_s: x_star,
            x_e: T_MAX,
            t_ver: x_star,
            tx_id,
        };
        return SpliceOutcome {
            case: EvolutionCase::CaseBFutureOrDisjoint,
            closed: Vec::new(),
            watermark_updated: Vec::new(),
            inserted: vec![new_rec],
        };
    }

    let mut cover: Vec<(TimePoint, TimePoint)> = Vec::new();
    let mut closed: Vec<EdgeVersion> = Vec::new();
    let mut watermark_updated: Vec<(VersionId, TimePoint)> = Vec::new();
    let mut remainders: Vec<EdgeVersion> = Vec::new();

    for &e in &overlapping {
        if enable_cover_set && e.value == v_in {
            // Case D: Idempotent duplicate re-confirmation -> bump watermark only
            let new_ver = e.t_ver.max(x_star);
            watermark_updated.push((e.id, new_ver));
            let cs = e.v_s.max(t_s);
            let ce = e.v_e.min(t_e);
            if cs < ce {
                cover.push((cs, ce));
            }
        } else {
            // Close conflicting record at x_star
            let mut closed_e = e.clone();
            closed_e.x_e = x_star;
            closed.push(closed_e);

            // Left remainder [e.v_s, t_s)
            if e.v_s < t_s {
                remainders.push(EdgeVersion {
                    id: alloc_version_id(),
                    key,
                    value: e.value,
                    v_s: e.v_s,
                    v_e: t_s,
                    x_s: x_star,
                    x_e: T_MAX,
                    t_ver: x_star,
                    tx_id,
                });
            }

            // Right remainder [t_e, e.v_e)
            if t_e < e.v_e {
                remainders.push(EdgeVersion {
                    id: alloc_version_id(),
                    key,
                    value: e.value,
                    v_s: t_e,
                    v_e: e.v_e,
                    x_s: x_star,
                    x_e: T_MAX,
                    t_ver: x_star,
                    tx_id,
                });
            }
        }
    }

    let uncovered = decompose_disjoint(t_s, t_e, &cover);
    let mut inserted = remainders;
    for (us, ue) in &uncovered {
        inserted.push(EdgeVersion {
            id: alloc_version_id(),
            key,
            value: v_in,
            v_s: *us,
            v_e: *ue,
            x_s: x_star,
            x_e: T_MAX,
            t_ver: x_star,
            tx_id,
        });
    }

    // Classify evolution case for telemetry
    let case = if uncovered.is_empty() && closed.is_empty() && !watermark_updated.is_empty() {
        EvolutionCase::CaseDDuplicateConfirm
    } else if overlapping.len() > 1 {
        EvolutionCase::CaseEMultiSpan
    } else {
        let e0 = overlapping[0];
        if e0.v_e == T_MAX && t_s > e0.v_s && t_e == T_MAX {
            EvolutionCase::CaseAAppend
        } else {
            EvolutionCase::CaseCRetroactiveSplice
        }
    };

    SpliceOutcome {
        case,
        closed,
        watermark_updated,
        inserted,
    }
}
