pub mod algebra;
pub mod baselines;
pub mod hlc;
pub mod index;
pub mod model;
pub mod tx;

pub use algebra::{bitemporal_update, decompose_disjoint, SpliceOutcome};
pub use hlc::HybridLogicalClock;
pub use index::BiSRTreeEngine;
pub use model::{
    ConflictKey, EdgeVersion, EvolutionCase, Rect2D, TimePoint, T_MAX, T_MIN,
};
pub use tx::lineage::LineageGraph;
pub use tx::lock_manager::KeyLockManager;
pub use tx::wal::{WalFrame, WalManager};

/// Runtime provenance metadata embedded into every benchmark JSON report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Provenance {
    pub command: String,
    pub seed: u64,
    pub unix_timestamp_s: u64,
    pub rocksdb_backend: bool,
    pub note: String,
}

impl Provenance {
    pub fn capture(seed: u64, note: impl Into<String>) -> Self {
        let cmd = std::env::args().collect::<Vec<_>>().join(" ");
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            command: cmd,
            seed,
            unix_timestamp_s: ts,
            rocksdb_backend: cfg!(feature = "rocksdb-backend"),
            note: note.into(),
        }
    }
}
