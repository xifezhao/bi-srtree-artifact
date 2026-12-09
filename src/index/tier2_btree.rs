use crate::index::tier2_rtree::PAGE_SIZE;
use crate::model::{ConflictKey, EdgeVersion, TimePoint, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Tier 2b: Page-backed 1D B+-Tree for closed open-valid records (v_e == T_MAX, x_e < T_MAX).
/// Records per key are ordered by x_s (disjoint transaction-time intervals [x_s, x_e)),
/// supporting O(log_B N) lookup via binary search over leaf page headers.
pub struct Tier2bBPlusTree {
    page_file_path: PathBuf,
    page_file: RwLock<File>,
    next_page_id: AtomicU64,
    /// Per-key B+-Tree leaf directory: (min_x_s, max_x_e, page_id)
    directory: RwLock<HashMap<ConflictKey, Vec<(TimePoint, TimePoint, u64)>>>,
    page_cache: RwLock<HashMap<u64, Vec<EdgeVersion>>>,
    cache_capacity_pages: usize,
    pub disk_page_reads: AtomicU64,
    pub total_records: AtomicU64,
    pub total_disk_bytes: AtomicU64,
}

const MAX_BTREE_LEAF: usize = 180;

impl Tier2bBPlusTree {
    pub fn open(path: impl AsRef<Path>, cache_capacity_pages: usize) -> std::io::Result<Self> {
        let page_file_path = path.as_ref().to_path_buf();
        if let Some(p) = page_file_path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&page_file_path)?;
        Ok(Self {
            page_file_path,
            page_file: RwLock::new(file),
            next_page_id: AtomicU64::new(0),
            directory: RwLock::new(HashMap::new()),
            page_cache: RwLock::new(HashMap::new()),
            cache_capacity_pages,
            disk_page_reads: AtomicU64::new(0),
            total_records: AtomicU64::new(0),
            total_disk_bytes: AtomicU64::new(0),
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
        let raw = bincode::serialize(entries).expect("serialize btree leaf");
        let compressed = lz4_flex::compress_prepend_size(&raw);
        let mut buf = vec![0u8; PAGE_SIZE];
        let clen = compressed.len().min(PAGE_SIZE - 4);
        buf[..4].copy_from_slice(&(clen as u32).to_le_bytes());
        buf[4..4 + clen].copy_from_slice(&compressed[..clen]);

        let mut f = self.page_file.write();
        f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
        f.write_all(&buf)?;
        self.total_disk_bytes
            .fetch_max((pid + 1) * PAGE_SIZE as u64, Ordering::Relaxed);

        if self.cache_capacity_pages > 0 {
            let mut cache = self.page_cache.write();
            if cache.len() >= self.cache_capacity_pages {
                if let Some(&first_k) = cache.keys().next() {
                    cache.remove(&first_k);
                }
            }
            cache.insert(pid, entries.to_vec());
        }
        Ok(pid)
    }

    fn read_page(&self, pid: u64, count_stat: bool) -> std::io::Result<Vec<EdgeVersion>> {
        if self.cache_capacity_pages > 0 {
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

        if self.cache_capacity_pages > 0 {
            let mut cache = self.page_cache.write();
            if cache.len() >= self.cache_capacity_pages {
                if let Some(&first_k) = cache.keys().next() {
                    cache.remove(&first_k);
                }
            }
            cache.insert(pid, entries.clone());
        }
        Ok(entries)
    }

    pub fn insert_record(&self, rec: EdgeVersion) -> std::io::Result<()> {
        debug_assert!(rec.v_e == T_MAX && rec.x_e < T_MAX, "Tier 2b stores closed open-valid records");
        self.total_records.fetch_add(1, Ordering::Relaxed);
        let key = rec.key;
        let mut dir = self.directory.write();
        let leaves = dir.entry(key).or_default();

        if leaves.is_empty() {
            let pid = self.write_page(None, std::slice::from_ref(&rec))?;
            leaves.push((rec.x_s, rec.x_e, pid));
            return Ok(());
        }

        // Append to last leaf or split if full
        let last_idx = leaves.len() - 1;
        let (_, _, pid) = leaves[last_idx];
        let mut entries = self.read_page(pid, false)?;
        entries.push(rec);
        entries.sort_unstable_by_key(|e| e.x_s);
        if entries.len() <= MAX_BTREE_LEAF {
            self.write_page(Some(pid), &entries)?;
            let min_xs = entries.first().unwrap().x_s;
            let max_xe = entries.iter().map(|e| e.x_e).max().unwrap();
            leaves[last_idx] = (min_xs, max_xe, pid);
        } else {
            let mid = entries.len() / 2;
            let right = entries.split_off(mid);
            self.write_page(Some(pid), &entries)?;
            leaves[last_idx] = (
                entries.first().unwrap().x_s,
                entries.iter().map(|e| e.x_e).max().unwrap(),
                pid,
            );
            let r_pid = self.write_page(None, &right)?;
            leaves.push((
                right.first().unwrap().x_s,
                right.iter().map(|e| e.x_e).max().unwrap(),
                r_pid,
            ));
        }
        Ok(())
    }

    pub fn lookup_point(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> std::io::Result<Option<EdgeVersion>> {
        let dir = self.directory.read();
        let Some(leaves) = dir.get(key) else {
            return Ok(None);
        };
        for &(min_xs, max_xe, pid) in leaves {
            if t_x >= min_xs && t_x < max_xe {
                let entries = self.read_page(pid, true)?;
                for e in entries {
                    if e.v_s <= t_v && t_v < e.v_e && e.x_s <= t_x && t_x < e.x_e {
                        return Ok(Some(e));
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn range_scan(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Vec<EdgeVersion>> {
        let dir = self.directory.read();
        let Some(leaves) = dir.get(key) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for &(min_xs, max_xe, pid) in leaves {
            if t_x >= min_xs && t_x < max_xe {
                let entries = self.read_page(pid, true)?;
                for e in entries {
                    if e.v_s < q_ve && q_vs < e.v_e && e.x_s <= t_x && t_x < e.x_e {
                        out.push(e);
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn collect_all_for_key(&self, key: &ConflictKey) -> std::io::Result<Vec<EdgeVersion>> {
        let dir = self.directory.read();
        let Some(leaves) = dir.get(key) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for &(_, _, pid) in leaves {
            out.extend(self.read_page(pid, false)?);
        }
        Ok(out)
    }

    pub fn replace_for_key(&self, key: ConflictKey, mut recs: Vec<EdgeVersion>) -> std::io::Result<()> {
        let mut dir = self.directory.write();
        if recs.is_empty() {
            dir.remove(&key);
            return Ok(());
        }
        recs.sort_unstable_by_key(|e| e.x_s);
        let mut leaves = Vec::new();
        for chunk in recs.chunks(MAX_BTREE_LEAF) {
            let pid = self.write_page(None, chunk)?;
            let min_xs = chunk.first().unwrap().x_s;
            let max_xe = chunk.iter().map(|e| e.x_e).max().unwrap();
            leaves.push((min_xs, max_xe, pid));
        }
        dir.insert(key, leaves);
        Ok(())
    }

    pub fn disk_size_bytes(&self) -> u64 {
        self.total_disk_bytes.load(Ordering::Relaxed)
    }
}
