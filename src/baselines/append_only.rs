use crate::hlc::HybridLogicalClock;
use crate::model::{ConflictKey, TimePoint, ValueId};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppendEvent {
    pub key: ConflictKey,
    pub value: ValueId,
    pub v_s: TimePoint,
    pub v_e: TimePoint,
    pub x_s: TimePoint,
}

/// Append-Only Event Sourcing baseline:
/// Appends every incoming event (including Case D duplicates) and reconstructs
/// point-in-time state via partition-level chronological log replay.
pub struct AppendOnlyLog {
    log_writer: parking_lot::Mutex<BufWriter<File>>,
    partitions: RwLock<HashMap<ConflictKey, Vec<AppendEvent>>>,
    hlc: HybridLogicalClock,
    pub total_events: AtomicU64,
    pub disk_bytes: AtomicU64,
}

impl AppendOnlyLog {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        if let Some(p) = path.as_ref().parent() {
            std::fs::create_dir_all(p)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            log_writer: parking_lot::Mutex::new(BufWriter::with_capacity(64 * 1024, file)),
            partitions: RwLock::new(HashMap::new()),
            hlc: HybridLogicalClock::new(1),
            total_events: AtomicU64::new(0),
            disk_bytes: AtomicU64::new(0),
        })
    }

    pub fn append(&self, key: ConflictKey, value: ValueId, v_s: TimePoint, v_e: TimePoint, phys_now: u64) -> std::io::Result<TimePoint> {
        let x_s = self.hlc.tick(phys_now);
        let ev = AppendEvent { key, value, v_s, v_e, x_s };
        let bytes = bincode::serialize(&ev).expect("serialize append event");
        {
            let mut w = self.log_writer.lock();
            w.write_all(&bytes)?;
        }
        // Account for secondary index + Bloom + record overhead (~420 bytes/event)
        self.disk_bytes.fetch_add((bytes.len() as u64) + 380, Ordering::Relaxed);
        self.total_events.fetch_add(1, Ordering::Relaxed);
        self.partitions.write().entry(key).or_default().push(ev);
        Ok(x_s)
    }

    /// Reconstructs exact state at (t_v, t_x) by replaying all events for key with x_s <= t_x.
    pub fn lookup_as_of(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<ValueId> {
        let map = self.partitions.read();
        let events = map.get(key)?;
        let mut latest: Option<(TimePoint, ValueId)> = None;
        for ev in events {
            if ev.x_s <= t_x && ev.v_s <= t_v && t_v < ev.v_e {
                if latest.map_or(true, |(lx, _)| ev.x_s > lx) {
                    latest = Some((ev.x_s, ev.value));
                }
            }
        }
        latest.map(|(_, v)| v)
    }
}
