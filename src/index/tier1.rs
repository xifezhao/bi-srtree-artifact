use crate::model::{ConflictKey, EdgeVersion, TimePoint, VersionId, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;

/// Tier 1: In-memory DRAM active segment index (x_e == T_MAX).
/// Organized per conflict key kappa, keeping active segments sorted by v_s.
/// Since active segments per key are pairwise disjoint on [v_s, v_e),
/// point lookup at t_v uses binary search in O(log m_act).
pub struct Tier1Index {
    shards: Vec<RwLock<HashMap<ConflictKey, Vec<EdgeVersion>>>>,
    num_shards: usize,
}

impl Tier1Index {
    pub fn new(num_shards: usize) -> Self {
        let num_shards = num_shards.next_power_of_two();
        let mut shards = Vec::with_capacity(num_shards);
        for _ in 0..num_shards {
            shards.push(RwLock::new(HashMap::new()));
        }
        Self { shards, num_shards }
    }

    #[inline]
    fn shard_idx(&self, key: &ConflictKey) -> usize {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        (h.finish() as usize) & (self.num_shards - 1)
    }

    pub fn get_active_for_key(&self, key: &ConflictKey) -> Vec<EdgeVersion> {
        let s = self.shards[self.shard_idx(key)].read();
        s.get(key).cloned().unwrap_or_default()
    }

    /// Applies a splice outcome atomically to Tier 1 for key kappa.
    pub fn apply_splice(
        &self,
        key: ConflictKey,
        closed_ids: &[VersionId],
        watermark_updates: &[(VersionId, TimePoint)],
        inserted: &[EdgeVersion],
    ) {
        let mut s = self.shards[self.shard_idx(&key)].write();
        let vec = s.entry(key).or_default();
        if !closed_ids.is_empty() {
            vec.retain(|e| !closed_ids.contains(&e.id));
        }
        for &(vid, new_ver) in watermark_updates {
            if let Some(rec) = vec.iter_mut().find(|e| e.id == vid) {
                if new_ver > rec.t_ver {
                    rec.t_ver = new_ver;
                }
            }
        }
        for rec in inserted {
            vec.push(rec.clone());
        }
        vec.sort_unstable_by_key(|e| e.v_s);
    }

    /// Active-only fast-path point lookup (t_x >= x_min_act or current time).
    pub fn lookup_point(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<EdgeVersion> {
        let s = self.shards[self.shard_idx(key)].read();
        let vec = s.get(key)?;
        // Binary search for the rightmost segment with v_s <= t_v
        let idx = vec.partition_point(|e| e.v_s <= t_v);
        if idx == 0 {
            return None;
        }
        let cand = &vec[idx - 1];
        if cand.v_s <= t_v && t_v < cand.v_e && cand.x_s <= t_x && t_x < T_MAX {
            Some(cand.clone())
        } else {
            None
        }
    }

    /// Valid-time range scan on active records overlapping [q_vs, q_ve) at transaction time t_x.
    pub fn range_scan(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> Vec<EdgeVersion> {
        let s = self.shards[self.shard_idx(key)].read();
        let Some(vec) = s.get(key) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in vec {
            if e.v_s >= q_ve {
                break;
            }
            if e.v_e > q_vs && e.x_s <= t_x && t_x < T_MAX {
                out.push(e.clone());
            }
        }
        out
    }

    pub fn total_active_records(&self) -> usize {
        self.shards
            .iter()
            .map(|sh| sh.read().values().map(|v| v.len()).sum::<usize>())
            .sum()
    }

    pub fn estimated_dram_bytes(&self) -> usize {
        let recs = self.total_active_records();
        recs * std::mem::size_of::<EdgeVersion>() + recs * 16
    }

    pub fn snapshot_all(&self) -> HashMap<ConflictKey, Vec<EdgeVersion>> {
        let mut out = HashMap::new();
        for sh in &self.shards {
            let guard = sh.read();
            for (k, v) in guard.iter() {
                out.insert(*k, v.clone());
            }
        }
        out
    }

    pub fn restore_all(&self, state: HashMap<ConflictKey, Vec<EdgeVersion>>) {
        for sh in &self.shards {
            sh.write().clear();
        }
        for (k, mut v) in state {
            v.sort_unstable_by_key(|e| e.v_s);
            let idx = self.shard_idx(&k);
            self.shards[idx].write().insert(k, v);
        }
    }
}
