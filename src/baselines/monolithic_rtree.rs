use crate::algebra::alloc_version_id;
use crate::hlc::HybridLogicalClock;
use crate::index::tier2_rtree::PAGE_SIZE;
use crate::model::{ConflictKey, EdgeVersion, Rect2D, TimePoint, ValueId, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_LEAF: usize = 128;
const MAX_INTERNAL: usize = 32;

#[derive(Clone)]
struct MonoNode {
    mbr: Rect2D,
    is_leaf: bool,
    page_id: Option<u64>,
    children: Vec<MonoNode>,
}

/// Standard 2D R*-Tree baseline storing active (x_e = T_MAX) and closed records
/// in a single monolithic page-backed tree, exhibiting infinite-ray MBR inflation.
pub struct MonolithicRStarTree {
    page_file: RwLock<File>,
    next_page_id: AtomicU64,
    root: RwLock<Option<MonoNode>>,
    active_by_key: RwLock<HashMap<ConflictKey, Vec<EdgeVersion>>>,
    page_cache: RwLock<HashMap<u64, Vec<EdgeVersion>>>,
    cache_capacity: usize,
    hlc: HybridLogicalClock,
    pub disk_page_reads: AtomicU64,
    pub total_records: AtomicU64,
}

impl MonolithicRStarTree {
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
            root: RwLock::new(None),
            active_by_key: RwLock::new(HashMap::new()),
            page_cache: RwLock::new(HashMap::new()),
            cache_capacity,
            hlc: HybridLogicalClock::new(1),
            disk_page_reads: AtomicU64::new(0),
            total_records: AtomicU64::new(0),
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
        let raw = bincode::serialize(entries).expect("serialize mono leaf");
        let compressed = lz4_flex::compress_prepend_size(&raw);
        let mut buf = vec![0u8; PAGE_SIZE];
        let clen = compressed.len().min(PAGE_SIZE - 4);
        buf[..4].copy_from_slice(&(clen as u32).to_le_bytes());
        buf[4..4 + clen].copy_from_slice(&compressed[..clen]);
        let mut f = self.page_file.write();
        f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
        f.write_all(&buf)?;
        if self.cache_capacity > 0 {
            let mut cache = self.page_cache.write();
            if cache.len() >= self.cache_capacity {
                if let Some(&k) = cache.keys().next() {
                    cache.remove(&k);
                }
            }
            cache.insert(pid, entries.to_vec());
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
            let mut cache = self.page_cache.write();
            if cache.len() >= self.cache_capacity {
                if let Some(&k) = cache.keys().next() {
                    cache.remove(&k);
                }
            }
            cache.insert(pid, entries.clone());
        }
        Ok(entries)
    }

    /// Inserts a record into the global monolithic 2D R*-Tree (including active x_e = T_MAX).
    pub fn update(
        &self,
        key: ConflictKey,
        v_in: ValueId,
        t_s: TimePoint,
        t_e: TimePoint,
        phys_now: u64,
    ) -> std::io::Result<TimePoint> {
        let x_star = self.hlc.tick(phys_now);
        let rec = EdgeVersion {
            id: alloc_version_id(),
            key,
            value: v_in,
            v_s: t_s,
            v_e: t_e,
            x_s: x_star,
            x_e: T_MAX,
            t_ver: x_star,
            tx_id: x_star as u64,
        };
        {
            let mut map = self.active_by_key.write();
            let list = map.entry(key).or_default();
            for e in list.iter_mut() {
                if e.v_s < t_e && t_s < e.v_e {
                    e.x_e = x_star;
                }
            }
            list.retain(|e| e.x_e == T_MAX);
            list.push(rec.clone());
        }

        self.total_records.fetch_add(1, Ordering::Relaxed);
        let mut root_guard = self.root.write();
        if let Some(root) = root_guard.as_mut() {
            self.insert_node(root, rec)?;
        } else {
            let mbr = rec.rect();
            let pid = self.write_page(None, &[rec])?;
            *root_guard = Some(MonoNode {
                mbr,
                is_leaf: true,
                page_id: Some(pid),
                children: Vec::new(),
            });
        }
        Ok(x_star)
    }

    fn insert_node(&self, node: &mut MonoNode, rec: EdgeVersion) -> std::io::Result<()> {
        let r_rect = rec.rect();
        node.mbr = node.mbr.mbr_union(&r_rect);
        if node.is_leaf {
            let pid = node.page_id.unwrap();
            let mut entries = self.read_page(pid, false)?;
            entries.push(rec);
            if entries.len() <= MAX_LEAF {
                self.write_page(Some(pid), &entries)?;
            } else {
                entries.sort_unstable_by_key(|e| (e.v_s, e.x_s));
                let mid = entries.len() / 2;
                let right = entries.split_off(mid);
                let l_mbr = entries.iter().fold(entries[0].rect(), |a, b| a.mbr_union(&b.rect()));
                let r_mbr = right.iter().fold(right[0].rect(), |a, b| a.mbr_union(&b.rect()));
                let l_pid = self.write_page(Some(pid), &entries)?;
                let r_pid = self.write_page(None, &right)?;
                node.is_leaf = false;
                node.page_id = None;
                node.children = vec![
                    MonoNode { mbr: l_mbr, is_leaf: true, page_id: Some(l_pid), children: Vec::new() },
                    MonoNode { mbr: r_mbr, is_leaf: true, page_id: Some(r_pid), children: Vec::new() },
                ];
            }
            return Ok(());
        }
        // Choose child with minimum overlap/area enlargement
        let best_idx = node
            .children
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let ea = a.mbr.mbr_union(&r_rect).area_f64() - a.mbr.area_f64();
                let eb = b.mbr.mbr_union(&r_rect).area_f64() - b.mbr.area_f64();
                ea.partial_cmp(&eb).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.insert_node(&mut node.children[best_idx], rec)?;
        if node.children.len() > MAX_INTERNAL {
            node.children.sort_by_key(|c| c.mbr.v_s);
            let mid = node.children.len() / 2;
            let right_c = node.children.split_off(mid);
            let left_c = std::mem::take(&mut node.children);
            let l_mbr = left_c.iter().fold(left_c[0].mbr, |a, b| a.mbr_union(&b.mbr));
            let r_mbr = right_c.iter().fold(right_c[0].mbr, |a, b| a.mbr_union(&b.mbr));
            node.children = vec![
                MonoNode { mbr: l_mbr, is_leaf: false, page_id: None, children: left_c },
                MonoNode { mbr: r_mbr, is_leaf: false, page_id: None, children: right_c },
            ];
        }
        Ok(())
    }

    pub fn lookup_as_of(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> std::io::Result<Option<EdgeVersion>> {
        let root_guard = self.root.read();
        let Some(root) = root_guard.as_ref() else {
            return Ok(None);
        };
        let mut best: Option<EdgeVersion> = None;
        self.search_point(root, key, t_v, t_x, &mut best)?;
        Ok(best)
    }

    fn search_point(
        &self,
        node: &MonoNode,
        key: &ConflictKey,
        t_v: TimePoint,
        t_x: TimePoint,
        best: &mut Option<EdgeVersion>,
    ) -> std::io::Result<()> {
        if !node.mbr.contains_point(t_v, t_x) {
            return Ok(());
        }
        if node.is_leaf {
            let entries = self.read_page(node.page_id.unwrap(), true)?;
            for e in entries {
                if &e.key == key && e.rect().contains_point(t_v, t_x) {
                    if best.as_ref().map_or(true, |b| e.x_s > b.x_s) {
                        *best = Some(e);
                    }
                }
            }
            return Ok(());
        }
        for ch in &node.children {
            if ch.mbr.contains_point(t_v, t_x) {
                self.search_point(ch, key, t_v, t_x, best)?;
            }
        }
        Ok(())
    }

    pub fn range_scan_as_of(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Vec<EdgeVersion>> {
        let root_guard = self.root.read();
        let Some(root) = root_guard.as_ref() else {
            return Ok(Vec::new());
        };
        let q = Rect2D::new(q_vs, q_ve, t_x, t_x + 1);
        let mut out = Vec::new();
        self.search_rect(root, key, &q, &mut out)?;
        Ok(out)
    }

    fn search_rect(
        &self,
        node: &MonoNode,
        key: &ConflictKey,
        q: &Rect2D,
        out: &mut Vec<EdgeVersion>,
    ) -> std::io::Result<()> {
        if !node.mbr.overlaps_rect(q) {
            return Ok(());
        }
        if node.is_leaf {
            let entries = self.read_page(node.page_id.unwrap(), true)?;
            for e in entries {
                if &e.key == key && e.rect().overlaps_rect(q) {
                    out.push(e);
                }
            }
            return Ok(());
        }
        for ch in &node.children {
            if ch.mbr.overlaps_rect(q) {
                self.search_rect(ch, key, q, out)?;
            }
        }
        Ok(())
    }

    /// Fraction of internal MBRs that stretch to T_MAX (infinite-ray MBR inflation metric).
    pub fn infinite_mbr_fraction(&self) -> f64 {
        let root_guard = self.root.read();
        let Some(root) = root_guard.as_ref() else {
            return 0.0;
        };
        let mut total_internal = 0usize;
        let mut inf_internal = 0usize;
        fn walk(n: &MonoNode, tot: &mut usize, inf: &mut usize) {
            if n.is_leaf {
                return;
            }
            *tot += 1;
            if n.mbr.x_e == T_MAX || n.mbr.v_e == T_MAX {
                *inf += 1;
            }
            for c in &n.children {
                walk(c, tot, inf);
            }
        }
        walk(root, &mut total_internal, &mut inf_internal);
        if total_internal == 0 {
            0.0
        } else {
            inf_internal as f64 / total_internal as f64
        }
    }
}
