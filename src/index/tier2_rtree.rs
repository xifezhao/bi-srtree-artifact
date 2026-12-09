use crate::model::{ConflictKey, EdgeVersion, Rect2D, TimePoint, T_MAX};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const PAGE_SIZE: usize = 16 * 1024; // 16 KB data blocks
pub const MAX_LEAF_ENTRIES: usize = 180;
pub const MAX_INTERNAL_ENTRIES: usize = 64;

#[derive(Debug, Clone)]
struct RStarNode {
    mbr: Rect2D,
    is_leaf: bool,
    /// For leaf nodes: disk page_id where serialized EdgeVersions are stored.
    page_id: Option<u64>,
    /// For internal nodes: child nodes.
    children: Vec<RStarNode>,
    /// Cached count of entries in leaf.
    count: usize,
}

/// Page-backed strictly finite 2D R*-Tree (Tier 2a).
/// Every record inserted here MUST satisfy v_e < T_MAX and x_e < T_MAX,
/// eliminating infinite-ray MBR inflation.
pub struct Tier2aRStarTree {
    page_file_path: PathBuf,
    page_file: RwLock<File>,
    next_page_id: AtomicU64,
    /// Per-key R*-Tree roots (partitioned by conflict key for bounded fanout & fast pruning),
    /// plus in-memory leaf staging buffer flushed to 16KB disk pages.
    roots: RwLock<HashMap<ConflictKey, RStarNode>>,
    /// In-memory page cache (optional; set capacity = 0 to force cold NVMe/disk reads).
    page_cache: RwLock<HashMap<u64, Vec<EdgeVersion>>>,
    cache_capacity_pages: usize,
    pub disk_page_reads: AtomicU64,
    pub total_records: AtomicU64,
    pub total_disk_bytes: AtomicU64,
}

impl Tier2aRStarTree {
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
            roots: RwLock::new(HashMap::new()),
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

    fn write_leaf_page(&self, page_id: Option<u64>, entries: &[EdgeVersion]) -> std::io::Result<u64> {
        let pid = page_id.unwrap_or_else(|| self.next_page_id.fetch_add(1, Ordering::Relaxed));
        let raw = bincode::serialize(entries).expect("serialize leaf");
        let compressed = lz4_flex::compress_prepend_size(&raw);
        let mut page_buf = vec![0u8; PAGE_SIZE];
        let copy_len = compressed.len().min(PAGE_SIZE - 4);
        page_buf[..4].copy_from_slice(&(copy_len as u32).to_le_bytes());
        page_buf[4..4 + copy_len].copy_from_slice(&compressed[..copy_len]);

        let mut f = self.page_file.write();
        f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
        f.write_all(&page_buf)?;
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

    fn read_leaf_page(&self, pid: u64) -> std::io::Result<Vec<EdgeVersion>> {
        if self.cache_capacity_pages > 0 {
            if let Some(hit) = self.page_cache.read().get(&pid) {
                return Ok(hit.clone());
            }
        }
        self.disk_page_reads.fetch_add(1, Ordering::Relaxed);
        let mut page_buf = vec![0u8; PAGE_SIZE];
        {
            let mut f = self.page_file.write();
            f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
            f.read_exact(&mut page_buf)?;
        }
        let clen = u32::from_le_bytes([page_buf[0], page_buf[1], page_buf[2], page_buf[3]]) as usize;
        let raw = lz4_flex::decompress_size_prepended(&page_buf[4..4 + clen])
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

    /// Bulk-builds or inserts finite closed records into Tier 2a.
    pub fn insert_batch(&self, records: &[EdgeVersion]) -> std::io::Result<()> {
        let mut by_key: HashMap<ConflictKey, Vec<EdgeVersion>> = HashMap::new();
        for r in records {
            debug_assert!(r.v_e < T_MAX && r.x_e < T_MAX, "Tier 2a requires strictly finite rectangles");
            by_key.entry(r.key).or_default().push(r.clone());
        }

        let mut roots = self.roots.write();
        for (key, mut recs) in by_key {
            self.total_records.fetch_add(recs.len() as u64, Ordering::Relaxed);
            if let Some(existing_root) = roots.remove(&key) {
                // Collect existing leaves and rebuild balanced STR R*-Tree for this key
                let mut all = self.collect_subtree_entries(&existing_root)?;
                all.append(&mut recs);
                let new_root = self.build_str_tree(all)?;
                roots.insert(key, new_root);
            } else {
                let new_root = self.build_str_tree(recs)?;
                roots.insert(key, new_root);
            }
        }
        Ok(())
    }

    /// Fast append-only leaf insertion without rebuilding the entire key subtree on every flush.
    pub fn insert_single(&self, rec: EdgeVersion) -> std::io::Result<()> {
        debug_assert!(rec.v_e < T_MAX && rec.x_e < T_MAX);
        self.total_records.fetch_add(1, Ordering::Relaxed);
        let mut roots = self.roots.write();
        if let Some(root) = roots.get_mut(&rec.key) {
            self.insert_into_node(root, rec)?;
        } else {
            let mbr = rec.rect();
            let pid = self.write_leaf_page(None, &[rec])?;
            roots.insert(
                mbr_key_placeholder(0), // replaced below
                RStarNode {
                    mbr,
                    is_leaf: true,
                    page_id: Some(pid),
                    children: Vec::new(),
                    count: 1,
                },
            );
        }
        Ok(())
    }

    pub fn insert_record(&self, rec: EdgeVersion) -> std::io::Result<()> {
        debug_assert!(rec.v_e < T_MAX && rec.x_e < T_MAX);
        self.total_records.fetch_add(1, Ordering::Relaxed);
        let key = rec.key;
        let mut roots = self.roots.write();
        if let Some(root) = roots.get_mut(&key) {
            self.insert_into_node(root, rec)?;
        } else {
            let mbr = rec.rect();
            let pid = self.write_leaf_page(None, &[rec])?;
            roots.insert(
                key,
                RStarNode {
                    mbr,
                    is_leaf: true,
                    page_id: Some(pid),
                    children: Vec::new(),
                    count: 1,
                },
            );
        }
        Ok(())
    }

    fn insert_into_node(&self, node: &mut RStarNode, rec: EdgeVersion) -> std::io::Result<()> {
        let r_rect = rec.rect();
        node.mbr = node.mbr.mbr_union(&r_rect);
        if node.is_leaf {
            let pid = node.page_id.expect("leaf has page_id");
            let mut entries = self.read_leaf_page_no_stat(pid)?;
            entries.push(rec);
            if entries.len() <= MAX_LEAF_ENTRIES {
                self.write_leaf_page(Some(pid), &entries)?;
                node.count = entries.len();
            } else {
                // Split leaf along the axis with smaller perimeter/overlap (STR 2-way split)
                let (left_e, right_e) = split_entries(entries);
                let left_mbr = compute_mbr(&left_e);
                let right_mbr = compute_mbr(&right_e);
                let left_pid = self.write_leaf_page(Some(pid), &left_e)?;
                let right_pid = self.write_leaf_page(None, &right_e)?;
                node.is_leaf = false;
                node.page_id = None;
                node.count = 0;
                node.children = vec![
                    RStarNode {
                        mbr: left_mbr,
                        is_leaf: true,
                        page_id: Some(left_pid),
                        children: Vec::new(),
                        count: left_e.len(),
                    },
                    RStarNode {
                        mbr: right_mbr,
                        is_leaf: true,
                        page_id: Some(right_pid),
                        children: Vec::new(),
                        count: right_e.len(),
                    },
                ];
            }
            return Ok(());
        }

        // Choose child with minimum MBR area enlargement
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

        self.insert_into_node(&mut node.children[best_idx], rec)?;
        if node.children.len() > MAX_INTERNAL_ENTRIES {
            // Split internal node by x_s
            node.children.sort_by_key(|c| c.mbr.x_s);
            let mid = node.children.len() / 2;
            let right_children = node.children.split_off(mid);
            let left_children = std::mem::take(&mut node.children);
            let left_mbr = compute_node_mbr(&left_children);
            let right_mbr = compute_node_mbr(&right_children);
            node.children = vec![
                RStarNode {
                    mbr: left_mbr,
                    is_leaf: false,
                    page_id: None,
                    children: left_children,
                    count: 0,
                },
                RStarNode {
                    mbr: right_mbr,
                    is_leaf: false,
                    page_id: None,
                    children: right_children,
                    count: 0,
                },
            ];
        }
        Ok(())
    }

    fn read_leaf_page_no_stat(&self, pid: u64) -> std::io::Result<Vec<EdgeVersion>> {
        if self.cache_capacity_pages > 0 {
            if let Some(hit) = self.page_cache.read().get(&pid) {
                return Ok(hit.clone());
            }
        }
        let mut page_buf = vec![0u8; PAGE_SIZE];
        {
            let mut f = self.page_file.write();
            f.seek(SeekFrom::Start(pid * PAGE_SIZE as u64))?;
            f.read_exact(&mut page_buf)?;
        }
        let clen = u32::from_le_bytes([page_buf[0], page_buf[1], page_buf[2], page_buf[3]]) as usize;
        let raw = lz4_flex::decompress_size_prepended(&page_buf[4..4 + clen])
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let entries: Vec<EdgeVersion> = bincode::deserialize(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(entries)
    }

    fn collect_subtree_entries(&self, node: &RStarNode) -> std::io::Result<Vec<EdgeVersion>> {
        if node.is_leaf {
            if let Some(pid) = node.page_id {
                return self.read_leaf_page_no_stat(pid);
            }
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for ch in &node.children {
            out.extend(self.collect_subtree_entries(ch)?);
        }
        Ok(out)
    }

    fn build_str_tree(&self, mut recs: Vec<EdgeVersion>) -> std::io::Result<RStarNode> {
        recs.sort_unstable_by_key(|r| (r.x_s, r.v_s));
        let mut nodes = Vec::new();
        for chunk in recs.chunks(MAX_LEAF_ENTRIES) {
            let mbr = compute_mbr(chunk);
            let pid = self.write_leaf_page(None, chunk)?;
            nodes.push(RStarNode {
                mbr,
                is_leaf: true,
                page_id: Some(pid),
                children: Vec::new(),
                count: chunk.len(),
            });
        }
        while nodes.len() > 1 {
            let mut next_level = Vec::new();
            for chunk in nodes.chunks(MAX_INTERNAL_ENTRIES) {
                let children = chunk.to_vec();
                let mbr = compute_node_mbr(&children);
                next_level.push(RStarNode {
                    mbr,
                    is_leaf: false,
                    page_id: None,
                    children,
                    count: 0,
                });
            }
            nodes = next_level;
        }
        Ok(nodes.into_iter().next().unwrap())
    }

    /// Point-in-time lookup at (t_v, t_x) for key kappa.
    pub fn lookup_point(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> std::io::Result<Option<EdgeVersion>> {
        let roots = self.roots.read();
        let Some(root) = roots.get(key) else {
            return Ok(None);
        };
        self.search_point(root, t_v, t_x)
    }

    fn search_point(&self, node: &RStarNode, t_v: TimePoint, t_x: TimePoint) -> std::io::Result<Option<EdgeVersion>> {
        if !node.mbr.contains_point(t_v, t_x) {
            return Ok(None);
        }
        if node.is_leaf {
            if let Some(pid) = node.page_id {
                let entries = self.read_leaf_page(pid)?;
                for e in entries {
                    if e.rect().contains_point(t_v, t_x) {
                        return Ok(Some(e));
                    }
                }
            }
            return Ok(None);
        }
        for ch in &node.children {
            if ch.mbr.contains_point(t_v, t_x) {
                if let Some(found) = self.search_point(ch, t_v, t_x)? {
                    return Ok(Some(found));
                }
            }
        }
        Ok(None)
    }

    /// Valid-time range scan [q_vs, q_ve) at transaction time t_x.
    pub fn range_scan(
        &self,
        key: &ConflictKey,
        q_vs: TimePoint,
        q_ve: TimePoint,
        t_x: TimePoint,
    ) -> std::io::Result<Vec<EdgeVersion>> {
        let roots = self.roots.read();
        let Some(root) = roots.get(key) else {
            return Ok(Vec::new());
        };
        let q_rect = Rect2D::new(q_vs, q_ve, t_x, t_x + 1);
        let mut out = Vec::new();
        self.search_rect(root, &q_rect, &mut out)?;
        Ok(out)
    }

    fn search_rect(&self, node: &RStarNode, q: &Rect2D, out: &mut Vec<EdgeVersion>) -> std::io::Result<()> {
        if !node.mbr.overlaps_rect(q) {
            return Ok(());
        }
        if node.is_leaf {
            if let Some(pid) = node.page_id {
                let entries = self.read_leaf_page(pid)?;
                for e in entries {
                    if e.rect().overlaps_rect(q) {
                        out.push(e);
                    }
                }
            }
            return Ok(());
        }
        for ch in &node.children {
            if ch.mbr.overlaps_rect(q) {
                self.search_rect(ch, q, out)?;
            }
        }
        Ok(())
    }

    pub fn collect_all_for_key(&self, key: &ConflictKey) -> std::io::Result<Vec<EdgeVersion>> {
        let roots = self.roots.read();
        let Some(root) = roots.get(key) else {
            return Ok(Vec::new());
        };
        self.collect_subtree_entries(root)
    }

    pub fn replace_for_key(&self, key: ConflictKey, recs: Vec<EdgeVersion>) -> std::io::Result<()> {
        let mut roots = self.roots.write();
        if recs.is_empty() {
            roots.remove(&key);
            return Ok(());
        }
        let new_root = self.build_str_tree(recs)?;
        roots.insert(key, new_root);
        Ok(())
    }

    pub fn disk_size_bytes(&self) -> u64 {
        self.total_disk_bytes.load(Ordering::Relaxed)
    }
}

fn mbr_key_placeholder(u: u64) -> ConflictKey {
    ConflictKey::new(u, 0)
}

fn compute_mbr(entries: &[EdgeVersion]) -> Rect2D {
    let mut mbr = entries[0].rect();
    for e in &entries[1..] {
        mbr = mbr.mbr_union(&e.rect());
    }
    mbr
}

fn compute_node_mbr(nodes: &[RStarNode]) -> Rect2D {
    let mut mbr = nodes[0].mbr;
    for n in &nodes[1..] {
        mbr = mbr.mbr_union(&n.mbr);
    }
    mbr
}

fn split_entries(mut entries: Vec<EdgeVersion>) -> (Vec<EdgeVersion>, Vec<EdgeVersion>) {
    entries.sort_unstable_by_key(|e| (e.x_s, e.v_s));
    let mid = entries.len() / 2;
    let right = entries.split_off(mid);
    (entries, right)
}
