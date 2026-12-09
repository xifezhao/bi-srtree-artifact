use crate::hlc::HybridLogicalClock;
use crate::model::{ConflictKey, TimePoint, ValueId, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct SingleTempEdge {
    pub value: ValueId,
    pub v_s: TimePoint,
    pub v_e: TimePoint,
    pub x_s: TimePoint,
    pub x_e: TimePoint,
}

/// Zep / Graphiti-style Temporal KG baseline:
/// Tracks valid-time and transaction-time on edges and invalidates overlapping
/// active assertions upon ingestion, WITHOUT SQL:2011 left/right remainder splicing.
/// As a result, retroactive Case C updates leave historical blind spots.
pub struct SingleTemporalKg {
    edges: RwLock<HashMap<ConflictKey, Vec<SingleTempEdge>>>,
    hlc: HybridLogicalClock,
}

impl SingleTemporalKg {
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            hlc: HybridLogicalClock::new(1),
        }
    }

    pub fn update(&self, key: ConflictKey, value: ValueId, v_s: TimePoint, v_e: TimePoint, phys_now: u64) -> TimePoint {
        let x_star = self.hlc.tick(phys_now);
        let mut map = self.edges.write();
        let list = map.entry(key).or_default();
        // Close any active edge overlapping [v_s, v_e) without emitting remainders
        for e in list.iter_mut() {
            if e.x_e == T_MAX && e.v_s < v_e && v_s < e.v_e {
                e.x_e = x_star;
                // Truncate valid_end to v_s only if forward (naive invalidation)
                if v_s > e.v_s && e.v_e == T_MAX {
                    e.v_e = v_s;
                }
            }
        }
        list.push(SingleTempEdge {
            value,
            v_s,
            v_e,
            x_s: x_star,
            x_e: T_MAX,
        });
        x_star
    }

    pub fn lookup_as_of(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<ValueId> {
        let map = self.edges.read();
        let list = map.get(key)?;
        let mut best: Option<(TimePoint, ValueId)> = None;
        for e in list {
            if e.v_s <= t_v && t_v < e.v_e && e.x_s <= t_x && t_x < e.x_e {
                if best.map_or(true, |(bx, _)| e.x_s > bx) {
                    best = Some((e.x_s, e.value));
                }
            }
        }
        best.map(|(_, v)| v)
    }
}

impl Default for SingleTemporalKg {
    fn default() -> Self {
        Self::new()
    }
}
