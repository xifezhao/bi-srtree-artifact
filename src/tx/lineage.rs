use crate::model::ConflictKey;
use parking_lot::RwLock;
use std::collections::HashMap;

pub type ArtifactId = u64;
pub type Epoch = u64;

#[derive(Debug, Clone)]
pub struct DerivedArtifact {
    pub id: ArtifactId,
    /// Base key dependencies with the epoch observed when the artifact was derived.
    pub base_deps: Vec<(ConflictKey, Epoch)>,
    /// Upstream derived artifact dependencies (for DAG cascading invalidation).
    pub parent_artifacts: Vec<ArtifactId>,
}

const LINEAGE_SHARDS: usize = 256;

/// Epoch-based Cascading Lineage DAG Invalidation (Section 5.3).
/// Write path is O(1) per modified key (striped epoch increment across 256 shards).
/// Read path is fail-closed: ValidCurrent(d) checks all base & upstream epochs.
pub struct LineageGraph {
    key_epochs: Vec<RwLock<HashMap<ConflictKey, Epoch>>>,
    artifacts: RwLock<HashMap<ArtifactId, DerivedArtifact>>,
}

impl LineageGraph {
    pub fn new() -> Self {
        let mut shards = Vec::with_capacity(LINEAGE_SHARDS);
        for _ in 0..LINEAGE_SHARDS {
            shards.push(RwLock::new(HashMap::new()));
        }
        Self {
            key_epochs: shards,
            artifacts: RwLock::new(HashMap::new()),
        }
    }

    #[inline]
    fn shard_idx(key: &ConflictKey) -> usize {
        ((key.u.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (key.r as u64)) as usize) % LINEAGE_SHARDS
    }

    #[inline]
    pub fn get_epoch(&self, key: &ConflictKey) -> Epoch {
        *self.key_epochs[Self::shard_idx(key)].read().get(key).unwrap_or(&0)
    }

    /// O(1) write-path epoch bump whenever a splice closes or mutates key kappa.
    #[inline]
    pub fn bump_epoch(&self, key: ConflictKey) -> Epoch {
        let mut map = self.key_epochs[Self::shard_idx(&key)].write();
        let entry = map.entry(key).or_insert(0);
        *entry += 1;
        *entry
    }

    pub fn register_artifact(
        &self,
        id: ArtifactId,
        base_keys: &[ConflictKey],
        parent_artifacts: Vec<ArtifactId>,
    ) {
        let base_deps = base_keys
            .iter()
            .map(|k| (*k, self.get_epoch(k)))
            .collect();
        self.artifacts.write().insert(
            id,
            DerivedArtifact {
                id,
                base_deps,
                parent_artifacts,
            },
        );
    }

    /// Fail-closed recursive lineage validity check (Property P5).
    pub fn valid_current(&self, id: ArtifactId) -> bool {
        let artifacts = self.artifacts.read();
        self.valid_recursive(id, &artifacts)
    }

    fn valid_recursive(
        &self,
        id: ArtifactId,
        artifacts: &HashMap<ArtifactId, DerivedArtifact>,
    ) -> bool {
        let Some(art) = artifacts.get(&id) else {
            return false;
        };
        for (k, snap_epoch) in &art.base_deps {
            let curr = self.get_epoch(k);
            if curr != *snap_epoch {
                return false;
            }
        }
        for &pid in &art.parent_artifacts {
            if !self.valid_recursive(pid, artifacts) {
                return false;
            }
        }
        true
    }
}

impl Default for LineageGraph {
    fn default() -> Self {
        Self::new()
    }
}
