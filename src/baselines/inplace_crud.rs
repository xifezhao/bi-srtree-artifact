use crate::hlc::HybridLogicalClock;
use crate::model::{ConflictKey, TimePoint, ValueId};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct InPlaceEdge {
    pub value: ValueId,
    pub v_s: TimePoint,
    pub v_e: TimePoint,
    pub x_s: TimePoint,
}

/// Neo4j-style In-Place CRUD property graph baseline:
/// Mutates edge (u, r) in-place, overwriting prior versions.
pub struct InPlaceCrudGraph {
    edges: RwLock<HashMap<ConflictKey, InPlaceEdge>>,
    hlc: HybridLogicalClock,
    pub mutations: AtomicU64,
}

impl InPlaceCrudGraph {
    pub fn new() -> Self {
        Self {
            edges: RwLock::new(HashMap::new()),
            hlc: HybridLogicalClock::new(1),
            mutations: AtomicU64::new(0),
        }
    }

    pub fn update(&self, key: ConflictKey, value: ValueId, v_s: TimePoint, v_e: TimePoint, phys_now: u64) -> TimePoint {
        let x_s = self.hlc.tick(phys_now);
        self.edges.write().insert(key, InPlaceEdge { value, v_s, v_e, x_s });
        self.mutations.fetch_add(1, Ordering::Relaxed);
        x_s
    }

    pub fn lookup_as_of(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<ValueId> {
        let map = self.edges.read();
        let e = map.get(key)?;
        if e.v_s <= t_v && t_v < e.v_e && e.x_s <= t_x {
            Some(e.value)
        } else {
            None
        }
    }

    pub fn version_count(&self) -> usize {
        self.edges.read().len()
    }
}

impl Default for InPlaceCrudGraph {
    fn default() -> Self {
        Self::new()
    }
}
