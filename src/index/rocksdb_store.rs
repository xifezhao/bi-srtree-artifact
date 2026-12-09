//! Real RocksDB-backed Tier 2 compact storage backend (feature = "rocksdb-backend").
//! Configured with 16 KB data blocks, 10-bit/key Bloom filters, LZ4 compression,
//! and O_DIRECT I/O for flush/compaction as specified in Section 7.1.

use crate::index::compaction::coalesce_rectangles;
use crate::model::{ConflictKey, EdgeVersion, TimePoint};
use rocksdb::{
    BlockBasedOptions, DBCompressionType, IteratorMode, Options, WriteBatch, DB,
};
use std::path::{Path, PathBuf};

pub struct RocksDbTier2Store {
    db: DB,
    path: PathBuf,
}

impl RocksDbTier2Store {
    pub fn open(path: impl AsRef<Path>, use_direct_io: bool) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;

        let mut block_opts = BlockBasedOptions::default();
        block_opts.set_block_size(16 * 1024); // 16 KB data blocks
        block_opts.set_bloom_filter(10.0, false); // 10-bit/key Bloom filter

        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.set_block_based_table_factory(&block_opts);
        opts.set_compression_type(DBCompressionType::Lz4);
        if use_direct_io {
            opts.set_use_direct_io_for_flush_and_compaction(true);
            opts.set_use_direct_reads(true);
        }
        opts.set_max_background_jobs(4);

        let db = DB::open(&opts, &path).map_err(|e| e.to_string())?;
        Ok(Self { db, path })
    }

    #[inline]
    fn encode_key(key: &ConflictKey, id: u64) -> [u8; 20] {
        let mut buf = [0u8; 20];
        buf[0..8].copy_from_slice(&key.u.to_be_bytes());
        buf[8..12].copy_from_slice(&key.r.to_be_bytes());
        buf[12..20].copy_from_slice(&id.to_be_bytes());
        buf
    }

    pub fn put_batch(&self, records: &[EdgeVersion]) -> Result<(), String> {
        let mut batch = WriteBatch::default();
        for rec in records {
            let k = Self::encode_key(&rec.key, rec.id);
            let v = bincode::serialize(rec).map_err(|e| e.to_string())?;
            batch.put(k, v);
        }
        self.db.write(batch).map_err(|e| e.to_string())
    }

    pub fn lookup_key(&self, key: &ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<EdgeVersion> {
        let mut prefix = [0u8; 12];
        prefix[0..8].copy_from_slice(&key.u.to_be_bytes());
        prefix[8..12].copy_from_slice(&key.r.to_be_bytes());

        let iter = self.db.prefix_iterator(prefix);
        for item in iter.flatten() {
            let (k_bytes, v_bytes) = item;
            if k_bytes.len() < 12 || k_bytes[0..12] != prefix {
                break;
            }
            if let Ok(rec) = bincode::deserialize::<EdgeVersion>(&v_bytes) {
                if rec.rect().contains_point(t_v, t_x) {
                    return Some(rec);
                }
            }
        }
        None
    }

    /// Runs rectangular coalescing across all keys in RocksDB and triggers full SST compaction.
    pub fn compact_and_coalesce(&self) -> Result<(usize, usize), String> {
        let mut by_key: std::collections::HashMap<ConflictKey, Vec<EdgeVersion>> =
            std::collections::HashMap::new();
        let mut before_cnt = 0usize;

        for item in self.db.iterator(IteratorMode::Start).flatten() {
            if let Ok(rec) = bincode::deserialize::<EdgeVersion>(&item.1) {
                before_cnt += 1;
                by_key.entry(rec.key).or_default().push(rec);
            }
        }

        let mut batch = WriteBatch::default();
        let mut after_cnt = 0usize;
        for (key, recs) in by_key {
            for r in &recs {
                batch.delete(Self::encode_key(&key, r.id));
            }
            let coalesced = coalesce_rectangles(recs);
            after_cnt += coalesced.len();
            for r in &coalesced {
                let k = Self::encode_key(&key, r.id);
                let v = bincode::serialize(r).map_err(|e| e.to_string())?;
                batch.put(k, v);
            }
        }
        self.db.write(batch).map_err(|e| e.to_string())?;
        self.db.compact_range::<&[u8], &[u8]>(None, None);
        Ok((before_cnt, after_cnt))
    }

    /// Measures exact on-disk SSTable + WAL + manifest bytes in the RocksDB directory.
    pub fn disk_bytes(&self) -> u64 {
        let _ = self.db.flush();
        let mut total = 0u64;
        if let Ok(entries) = std::fs::read_dir(&self.path) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        total += meta.len();
                    }
                }
            }
        }
        total
    }
}
