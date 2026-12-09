use crate::algebra::{alloc_version_id, bitemporal_update};
use crate::hlc::HybridLogicalClock;
use crate::index::tier2_rtree::PAGE_SIZE;
use crate::model::{ConflictKey, EdgeVersion, TimePoint, ValueId, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LEAF: usize = 160;

/// Composite 1D B+-Tree ordered on (kappa, v_s) stored on 16KB disk pages.
/// Demonstrates linear O(N_kappa) scan degradation on active/historical lookups
/// because no single 1D prefix bounds both interval endpoints.
pub struct BTree1D {
    page_file: RwLock<File>,
    next_page_id: AtomicU64,
    key_pages: RwLock<HashMap<ConflictKey, Vec<u64>>>,
    active_cache: RwLock<HashMap<ConflictKey, Vec<EdgeVersion>>>,
    page_cache: RwLock<HashMap<u64, Vec<EdgeVersion>>>,
    cache_capacity: usize,
    hlc: HybridLogicalClock,
    pub disk_page_reads: AtomicU64,
}

impl BTree1D {
    pub fn open(path: impl AsRef<Path>, cache_capacity: usize) -> std::io::Result<Self> {
        if let Some(p) = path.as_ref().parent() {
            std::fs::create_dir_all(p)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            page_file: RwLock::new(file),
            next_page_id: AtomicU64::new(0),
            key_pages: RwLock::new(HashMap::new()),
            active_cache: RwLock::new(HashMap::new()),
            page_cache: RwLock::new(HashMap::new()),
            cache_capacity,
            hlc: HybridLogicalClock::new(1),
            disk_page_reads: AtomicU64::new(0),
        })
    }

    pub fn drop_caches(&self) {
        self.page_cache.write().clear();
    }

    pub fn reset_io_counters(&self) {
        self.disk_page_reads.store(0, Ordering::Relaxed);
    }

    fn write_page(&self, pid_opt: Option<u64>, entries: &[EdgeVersion]) -> std::io::Result<u64> {
        let pid = pid_opt.unwrap_or_else(|| self.next_page_id.fetch_add(1, Ordering::Relaxed));
        let raw = bincode::serialize(entries).expect("serialize btree1d");
        let compressed = lz4_flex::compress_prepend_size(&raw);
        let mut buf = vec![0u8; PAGE_SIZE];
        let clen = compressed.len().min(PAGE_SIZE - 4);
        buf[..4].copy_from_slice(&(clen as u32).to_le_bytes());
        buf[4..4 + clen].copy_from_slice(&compressed[..clen]);
        let mut f = self.page_file.write();
        f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
        f.write_all(&buf)?;
        if self.cache_capacity > 0 {
            let mut c = self.page_cache.write();
            if c.len() >= self.cache_capacity {
                if let Some(&k) = c.keys().next() {
                    c.remove(&k);
                }
            }
            c.insert(pid, entries.to_vec());
        }
        Ok(pid)
    }

    fn read_page(&self, pid: u64, count_stat: bool) -> std::io::Result<Vec<EdgeVersion>> {
        if self.cache_capacity > 0 {
            if let Some(hit) = self.page_cache.read().get(&pid) {
                return Ok(hit.clone());
            }
        }
        if count_stat {
            self.disk_page_reads.fetch_add(1, Ordering::Relaxed);
        }
        let mut buf = vec![0u8; PAGE_SIZE];
        {
            let mut f = self.page_file.write();
            f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
            f.read_exact(&mut buf)?;
        }
        let clen = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let raw = lz4_flex::decompress_size_prepended(&buf[4..4 + clen])
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let entries: Vec<EdgeVersion> = bincode::deserialize(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if self.cache_capacity > 0 {
            let mut c = self.page_cache.write();
            if c.len() >= self.cache_capacity {
                if let Some(&k) = c.keys().next() {
                    c.remove(&k);
                }
            }
            c.insert(pid, entries.clone());
        }
        Ok(entries)
    }

    pub fn update(
        &self,
        key: ConflictKey,
        v_in: ValueId,
        t_s: TimePoint,
        t_e: TimePoint,
        phys_now: u64,
    ) -> std::io::Result<TimePoint> {
        let x_star = self.hlc.tick(phys_now);
        let active = {
            let map = self.active_cache.read();
            map.get(&key).cloned().unwrap_or_default()
        };
        let outcome = bitemporal_update(&active, key, v_in, t_s, t_e, x_star, x_star as u64, true);

        {
            let mut map = self.active_cache.write();
            let list = map.entry(key).or_default();
            let closed_ids: Vec<u64> = outcome.closed.iter().map(|e| e.id).collect();
            list.retain(|e| !closed_ids.contains(&e.id));
            list.extend(outcome.inserted.iter().cloned());
        }

        // Persist all versions in (key, v_s)-ordered 1D pages
        let mut all_recs = Vec::new();
        all_recs.extend(outcome.closed);
        if all_recs.is_empty() && outcome.inserted.is_empty() {
            return Ok(x_star);
        }
        // Append to key's 1D page chain
        let mut kp = self.key_pages.write();
        let pages = kp.entry(key).or_default();
        let to_store = if !all_recs.is_empty() {
            all_recs
        } else {
            vec![EdgeVersion {
                id: alloc_version_id(),
                key,
                value: v_in,
                v_s: t_s,
                v_e: t_e,
                x_s: x_star,
                x_e: T_MAX,
                t_ver: x_star,
                tx_id: x_star as u64,
            }]
        };
        for rec in to_store {
            if let Some(&last_pid) = pages.last() {
                let mut entries = self.read_page(last_pid, false)?;
                if entries.len() < MAX_LEAF {
                    entries.push(rec);
                    entries.sort_unstable_by_key(|e| e.v_s);
                    self.write_page(Some(last_pid), &entries)?;
                    continue;
                }
            }
            let pid = self.write_page(None, &[rec])?;
            pages.push(pid);
        }
        Ok(x_star)
    }

    pub fn lookup_as_of(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> std::io::Result<Option<EdgeVersion>> {
        // Must scan all 1D pages for key where v_s <= t_v
        let pages = {
            let kp = self.key_pages.read();
            kp.get(key).cloned().unwrap_or_default()
        };
        for pid in pages {
            let entries = self.read_page(pid, true)?;
            for e in entries {
                if e.rect().contains_point(t_v, t_x) {
                    return Ok(Some(e));
                }
            }
        }
        // Fallback check active
        let map = self.active_cache.read();
        if let Some(list) = map.get(key) {
            for e in list {
                if e.rect().contains_point(t_v, t_x) {
                    return Ok(Some(e.clone()));
                }
            }
        }
        Ok(None)
    }

    pub fn range_scan_as_of(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Vec<EdgeVersion>> {
        let pages = {
            let kp = self.key_pages.read();
            kp.get(key).cloned().unwrap_or_default()
        };
        let mut out = Vec::new();
        for pid in pages {
            let entries = self.read_page(pid, true)?;
            for e in entries {
                if e.v_s < q_ve && q_vs < e.v_e && e.x_s <= t_x && t_x < e.x_e {
                    out.push(e);
                }
            }
        }
        Ok(out)
    }
}
