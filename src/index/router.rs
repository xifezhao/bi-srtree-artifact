use crate::algebra::{bitemporal_update, SpliceOutcome};
use crate::hlc::HybridLogicalClock;
use crate::index::compaction::coalesce_rectangles;
use crate::index::tier1::Tier1Index;
use crate::index::tier2_btree::Tier2bBPlusTree;
use crate::index::tier2_rtree::Tier2aRStarTree;
use crate::model::{ConflictKey, EdgeVersion, TimePoint, TxId, ValueId, T_MAX};
use crate::tx::lineage::LineageGraph;
use crate::tx::lock_manager::KeyLockManager;
use crate::tx::wal::{WalManager, WalPayload};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const MIGRATION_SHARDS: usize = 64;

/// Complete Dual-Axis Bi-SRTree Engine integrating:
/// - Tier 1 (DRAM active segment trees)
/// - Tier 2a (Page-backed strictly finite 2D R*-Tree)
/// - Tier 2b (Page-backed 1D B+-Tree for closed open-valid records)
/// - Key-level Strict 2PL + HLC + WAL + Epoch Lineage DAG
pub struct BiSRTreeEngine {
    pub tier1: Tier1Index,
    pub tier2a: Tier2aRStarTree,
    pub tier2b: Tier2bBPlusTree,
    pub lock_mgr: KeyLockManager,
    pub hlc: HybridLogicalClock,
    pub wal: Option<WalManager>,
    pub lineage: LineageGraph,
    pub enable_cover_set: bool,
    pub serializable_locking: bool,
    pub enable_migration_buffer: bool,
    migration_buf: Vec<Mutex<HashMap<ConflictKey, Vec<EdgeVersion>>>>,
    next_tx_id: AtomicU64,
    closed_versions_count: AtomicU64,
    pub watermark_log_bytes: AtomicU64,
    wal_sync_on_commit: AtomicBool,
    /// Optional mutex only for Snapshot Isolation vs 2PL comparison
    _si_dummy: Mutex<()>,
}

impl BiSRTreeEngine {
    pub fn open(
        data_dir: impl AsRef<Path>,
        cache_pages: usize,
        enable_cover_set: bool,
        enable_wal: bool,
        wal_sync: bool,
    ) -> std::io::Result<Self> {
        Self::open_with_wal_stripes(data_dir, cache_pages, enable_cover_set, enable_wal, wal_sync, 1, false)
    }

    pub fn open_with_wal_stripes(
        data_dir: impl AsRef<Path>,
        cache_pages: usize,
        enable_cover_set: bool,
        enable_wal: bool,
        wal_sync: bool,
        wal_stripes: usize,
        enable_migration_buffer: bool,
    ) -> std::io::Result<Self> {
        let dir = data_dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let tier2a = Tier2aRStarTree::open(dir.join("tier2a_rtree.pages"), cache_pages)?;
        let tier2b = Tier2bBPlusTree::open(dir.join("tier2b_btree.pages"), cache_pages)?;
        let wal = if enable_wal {
            Some(WalManager::open_striped(dir.join("engine.wal"), wal_stripes)?)
        } else {
            None
        };
        let mut migration_buf = Vec::with_capacity(MIGRATION_SHARDS);
        for _ in 0..MIGRATION_SHARDS {
            migration_buf.push(Mutex::new(HashMap::new()));
        }
        Ok(Self {
            tier1: Tier1Index::new(256),
            tier2a,
            tier2b,
            lock_mgr: KeyLockManager::new(),
            hlc: HybridLogicalClock::new(1),
            wal,
            lineage: LineageGraph::new(),
            enable_cover_set,
            serializable_locking: true,
            enable_migration_buffer,
            migration_buf,
            next_tx_id: AtomicU64::new(1),
            closed_versions_count: AtomicU64::new(0),
            watermark_log_bytes: AtomicU64::new(0),
            wal_sync_on_commit: AtomicBool::new(wal_sync),
            _si_dummy: Mutex::new(()),
        })
    }

    #[inline]
    fn migration_shard(key: &ConflictKey) -> usize {
        ((key.u.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (key.r as u64)) as usize) % MIGRATION_SHARDS
    }

    /// Flushes all buffered closed records from the striped Migration Buffer into Tier 2a/2b.
    pub fn flush_migration_buffer(&self) -> std::io::Result<usize> {
        let mut flushed = 0usize;
        for shard in &self.migration_buf {
            let drained: HashMap<ConflictKey, Vec<EdgeVersion>> = {
                let mut map = shard.lock();
                std::mem::take(&mut *map)
            };
            for (_k, recs) in drained {
                for rec in recs {
                    if rec.v_e == T_MAX {
                        self.tier2b.insert_record(rec)?;
                    } else {
                        self.tier2a.insert_record(rec)?;
                    }
                    flushed += 1;
                }
            }
        }
        Ok(flushed)
    }

    pub fn set_serializable_locking(&mut self, enabled: bool) {
        self.serializable_locking = enabled;
    }

    /// Executes an atomic single-key BitemporalUpdate transaction.
    pub fn update(
        &self,
        key: ConflictKey,
        v_in: ValueId,
        t_s: TimePoint,
        t_e: TimePoint,
        phys_now: u64,
    ) -> std::io::Result<(TimePoint, SpliceOutcome)> {
        let tx_id: TxId = self.next_tx_id.fetch_add(1, Ordering::Relaxed);
        let _guard = if self.serializable_locking {
            Some(self.lock_mgr.lock_single(&key))
        } else {
            None
        };

        let x_star = self.hlc.tick(phys_now);
        let active = self.tier1.get_active_for_key(&key);
        if !self.serializable_locking {
            // Expose the read-compute-write concurrency window under Snapshot Isolation
            std::thread::yield_now();
        }
        let outcome = bitemporal_update(
            &active,
            key,
            v_in,
            t_s,
            t_e,
            x_star,
            tx_id,
            self.enable_cover_set,
        );

        // Log to WAL before mutating Tier 1 / Tier 2
        if let Some(wal) = &self.wal {
            let sync = self.wal_sync_on_commit.load(Ordering::Relaxed);
            let closed_ids: Vec<(u64, TimePoint)> =
                outcome.closed.iter().map(|e| (e.id, e.x_e)).collect();
            let splice_payload = WalPayload::SpliceFrame {
                tx_id,
                key,
                closed_ids,
                watermark_updates: outcome.watermark_updated.clone(),
                inserted: outcome.inserted.clone(),
            };
            let commit_payload = WalPayload::Commit { tx_id, x_star };
            if wal.num_stripes() > 1 {
                let stripe_idx = (key.u.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (key.r as u64)) as usize;
                wal.append_splice_commit_striped(stripe_idx, splice_payload, commit_payload, sync)?;
            } else {
                wal.append(splice_payload, false)?;
                wal.append(commit_payload, sync)?;
            }
        }

        // Apply to Tier 1
        let closed_ids: Vec<u64> = outcome.closed.iter().map(|e| e.id).collect();
        self.tier1.apply_splice(
            key,
            &closed_ids,
            &outcome.watermark_updated,
            &outcome.inserted,
        );

        // Track 16-byte external watermark log updates for Case D
        if !outcome.watermark_updated.is_empty() {
            self.watermark_log_bytes
                .fetch_add((outcome.watermark_updated.len() * 16) as u64, Ordering::Relaxed);
        }

        // Route closed records to striped Migration Buffer (batch flush) or synchronously to Tier 2a/2b
        if !outcome.closed.is_empty() {
            self.closed_versions_count
                .fetch_add(outcome.closed.len() as u64, Ordering::Relaxed);
            if self.enable_migration_buffer {
                let mut shard = self.migration_buf[Self::migration_shard(&key)].lock();
                shard.entry(key).or_default().extend(outcome.closed.iter().cloned());
            } else {
                for closed_rec in &outcome.closed {
                    if closed_rec.v_e == T_MAX {
                        self.tier2b.insert_record(closed_rec.clone())?;
                    } else {
                        self.tier2a.insert_record(closed_rec.clone())?;
                    }
                }
            }
        }

        // O(1) Lineage epoch bump if any state changed (closed or inserted)
        if !outcome.closed.is_empty() || !outcome.inserted.is_empty() {
            self.lineage.bump_epoch(key);
        }

        Ok((x_star, outcome))
    }

    /// Executes an atomic multi-key compound splice transaction in canonical Hash(kappa) lock order.
    pub fn update_multi(
        &self,
        ops: &[(ConflictKey, ValueId, TimePoint, TimePoint)],
        phys_now: u64,
    ) -> std::io::Result<TimePoint> {
        let tx_id: TxId = self.next_tx_id.fetch_add(1, Ordering::Relaxed);
        let keys: Vec<ConflictKey> = ops.iter().map(|op| op.0).collect();
        let _guards = if self.serializable_locking {
            Some(self.lock_mgr.lock_multi(&keys))
        } else {
            None
        };

        let mut seen_keys = std::collections::HashSet::with_capacity(ops.len());
        let mut x_star = self.hlc.tick(phys_now);

        for &(key, v_in, t_s, t_e) in ops {
            if !seen_keys.insert(key) {
                // Same conflict key updated twice in one compound tx: advance HLC sub-tick
                // so [x_s, x_e) remains strictly non-degenerate (x_s < x_e).
                x_star = self.hlc.tick(phys_now);
            }
            let active = self.tier1.get_active_for_key(&key);
            let outcome = bitemporal_update(
                &active,
                key,
                v_in,
                t_s,
                t_e,
                x_star,
                tx_id,
                self.enable_cover_set,
            );
            if let Some(wal) = &self.wal {
                let closed_ids: Vec<(u64, TimePoint)> =
                    outcome.closed.iter().map(|e| (e.id, e.x_e)).collect();
                wal.append(
                    WalPayload::SpliceFrame {
                        tx_id,
                        key,
                        closed_ids,
                        watermark_updates: outcome.watermark_updated.clone(),
                        inserted: outcome.inserted.clone(),
                    },
                    false,
                )?;
            }
            let closed_ids: Vec<u64> = outcome.closed.iter().map(|e| e.id).collect();
            self.tier1.apply_splice(
                key,
                &closed_ids,
                &outcome.watermark_updated,
                &outcome.inserted,
            );
            for closed_rec in &outcome.closed {
                self.closed_versions_count.fetch_add(1, Ordering::Relaxed);
                if closed_rec.v_e == T_MAX {
                    self.tier2b.insert_record(closed_rec.clone())?;
                } else {
                    self.tier2a.insert_record(closed_rec.clone())?;
                }
            }
            if !outcome.closed.is_empty() || !outcome.inserted.is_empty() {
                self.lineage.bump_epoch(key);
            }
        }

        if let Some(wal) = &self.wal {
            let sync = self.wal_sync_on_commit.load(Ordering::Relaxed);
            wal.append(WalPayload::Commit { tx_id, x_star }, sync)?;
        }

        Ok(x_star)
    }

    /// Cost-based Point-in-Time AS OF query router:
    /// 1. Check Tier 1 (DRAM active fast path)
    /// 2. If not found, probe Tier 2a (finite 2D R*-Tree) and Tier 2b (open-valid 1D B+-Tree)
    pub fn lookup_as_of(
        &self,
        key: &ConflictKey,
        t_v: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Option<EdgeVersion>> {
        if let Some(hit) = self.tier1.lookup_point(key, t_v, t_x) {
            return Ok(Some(hit));
        }
        if self.enable_migration_buffer {
            let shard = self.migration_buf[Self::migration_shard(key)].lock();
            if let Some(recs) = shard.get(key) {
                for r in recs {
                    if r.v_s <= t_v && t_v < r.v_e && r.x_s <= t_x && t_x < r.x_e {
                        return Ok(Some(r.clone()));
                    }
                }
            }
        }
        if let Some(hit) = self.tier2a.lookup_point(key, t_v, t_x)? {
            return Ok(Some(hit));
        }
        self.tier2b.lookup_point(key, t_v, t_x)
    }

    /// Valid-time range scan [q_vs, q_ve) at transaction time t_x.
    pub fn range_scan_as_of(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Vec<EdgeVersion>> {
        let mut res = self.tier1.range_scan(key, q_vs, q_ve, t_x);
        res.extend(self.tier2a.range_scan(key, q_vs, q_ve, t_x)?);
        res.extend(self.tier2b.range_scan(key, q_vs, q_ve, t_x)?);
        Ok(res)
    }

    /// Background rectangular coalescing for key kappa across Tier 2a and Tier 2b.
    pub fn compact_key(&self, key: ConflictKey) -> std::io::Result<()> {
        let _guard = self.lock_mgr.lock_single(&key);
        let finite = self.tier2a.collect_all_for_key(&key)?;
        if !finite.is_empty() {
            let coalesced = coalesce_rectangles(finite);
            self.tier2a.replace_for_key(key, coalesced)?;
        }
        let open_valid = self.tier2b.collect_all_for_key(&key)?;
        if !open_valid.is_empty() {
            let coalesced = coalesce_rectangles(open_valid);
            self.tier2b.replace_for_key(key, coalesced)?;
        }
        Ok(())
    }

    pub fn collect_all_records_for_key(&self, key: &ConflictKey) -> std::io::Result<Vec<EdgeVersion>> {
        let mut all = self.tier1.get_active_for_key(key);
        if self.enable_migration_buffer {
            let shard = self.migration_buf[Self::migration_shard(key)].lock();
            if let Some(recs) = shard.get(key) {
                all.extend(recs.iter().cloned());
            }
        }
        all.extend(self.tier2a.collect_all_for_key(key)?);
        all.extend(self.tier2b.collect_all_for_key(key)?);
        Ok(all)
    }

    pub fn total_versions(&self) -> usize {
        self.tier1.total_active_records()
            + self.tier2a.total_records.load(Ordering::Relaxed) as usize
            + self.tier2b.total_records.load(Ordering::Relaxed) as usize
    }

    pub fn total_disk_bytes(&self) -> u64 {
        self.tier2a.disk_size_bytes()
            + self.tier2b.disk_size_bytes()
            + self.watermark_log_bytes.load(Ordering::Relaxed)
    }

    pub fn drop_caches(&self) {
        self.tier2a.drop_caches();
        self.tier2b.drop_caches();
    }

    pub fn reset_io_counters(&self) {
        self.tier2a.reset_io_counters();
        self.tier2b.reset_io_counters();
    }

    pub fn total_disk_page_reads(&self) -> u64 {
        self.tier2a.disk_page_reads.load(Ordering::Relaxed)
            + self.tier2b.disk_page_reads.load(Ordering::Relaxed)
    }

    pub fn snapshot_tier1(&self) -> HashMap<ConflictKey, Vec<EdgeVersion>> {
        self.tier1.snapshot_all()
    }
}
