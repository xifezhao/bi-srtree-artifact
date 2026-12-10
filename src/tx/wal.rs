use crate::model::{ConflictKey, EdgeVersion, TimePoint, TxId, VersionId};
use crc32fast::Hasher;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub type Lsn = u64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WalPayload {
    Begin {
        tx_id: TxId,
    },
    SpliceFrame {
        tx_id: TxId,
        key: ConflictKey,
        closed_ids: Vec<(VersionId, TimePoint)>,
        watermark_updates: Vec<(VersionId, TimePoint)>,
        inserted: Vec<EdgeVersion>,
    },
    Commit {
        tx_id: TxId,
        x_star: TimePoint,
    },
    Abort {
        tx_id: TxId,
    },
    Checkpoint {
        checkpoint_lsn: Lsn,
        active_txs: Vec<TxId>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalFrame {
    pub lsn: Lsn,
    pub payload: WalPayload,
}

#[derive(Debug, Default)]
pub struct RecoveryStats {
    pub frames_read: usize,
    pub truncated_bytes: u64,
    pub committed_txs: usize,
    pub aborted_txs: usize,
    pub redone_splices: usize,
    pub undone_splices: usize,
}

/// Logical splice-frame Write-Ahead Log with CRC32 integrity checks, optional per-stripe sharding,
/// and ARIES 3-phase recovery.
pub struct WalManager {
    path: PathBuf,
    stripe_paths: Vec<PathBuf>,
    stripes: Vec<Mutex<BufWriter<File>>>,
    next_lsn: AtomicU64,
    last_checkpoint_lsn: AtomicU64,
}

impl WalManager {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        Self::open_striped(path, 1)
    }

    pub fn open_striped(path: impl AsRef<Path>, num_stripes: usize) -> std::io::Result<Self> {
        let num_stripes = num_stripes.max(1);
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut stripe_paths = Vec::with_capacity(num_stripes);
        let mut stripes = Vec::with_capacity(num_stripes);
        for s in 0..num_stripes {
            let sp = if num_stripes == 1 {
                path.clone()
            } else {
                let stem = path.file_stem().and_then(|x| x.to_str()).unwrap_or("engine");
                let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("wal");
                path.with_file_name(format!("{}_s{}.{}", stem, s, ext))
            };
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(&sp)?;
            stripe_paths.push(sp);
            stripes.push(Mutex::new(BufWriter::with_capacity(64 * 1024, file)));
        }
        Ok(Self {
            path,
            stripe_paths,
            stripes,
            next_lsn: AtomicU64::new(1),
            last_checkpoint_lsn: AtomicU64::new(0),
        })
    }

    pub fn num_stripes(&self) -> usize {
        self.stripes.len()
    }

    pub fn stripe_paths(&self) -> &[PathBuf] {
        &self.stripe_paths
    }

    #[inline]
    fn encode_frame(frame: &WalFrame) -> (u32, u32, Vec<u8>) {
        let bytes = bincode::serialize(frame).expect("WAL serialize");
        let mut hasher = Hasher::new();
        hasher.update(&bytes);
        let crc = hasher.finalize();
        (bytes.len() as u32, crc, bytes)
    }

    pub fn append(&self, payload: WalPayload, sync: bool) -> std::io::Result<Lsn> {
        self.append_stripe(0, payload, sync)
    }

    pub fn append_stripe(&self, stripe_idx: usize, payload: WalPayload, sync: bool) -> std::io::Result<Lsn> {
        let lsn = self.next_lsn.fetch_add(1, Ordering::AcqRel);
        let frame = WalFrame { lsn, payload };
        let (len, crc, bytes) = Self::encode_frame(&frame);

        let mut w = self.stripes[stripe_idx % self.stripes.len()].lock();
        w.write_all(&len.to_le_bytes())?;
        w.write_all(&crc.to_le_bytes())?;
        w.write_all(&bytes)?;
        if sync {
            w.flush()?;
            w.get_ref().sync_data()?;
        }
        Ok(lsn)
    }

    /// Appends a SpliceFrame + Commit pair to a single key-hashed stripe under one lock acquisition.
    pub fn append_splice_commit_striped(
        &self,
        stripe_idx: usize,
        splice_payload: WalPayload,
        commit_payload: WalPayload,
        sync: bool,
    ) -> std::io::Result<Lsn> {
        let lsn1 = self.next_lsn.fetch_add(2, Ordering::AcqRel);
        let lsn2 = lsn1 + 1;
        let (len1, crc1, bytes1) = Self::encode_frame(&WalFrame { lsn: lsn1, payload: splice_payload });
        let (len2, crc2, bytes2) = Self::encode_frame(&WalFrame { lsn: lsn2, payload: commit_payload });

        let mut w = self.stripes[stripe_idx % self.stripes.len()].lock();
        w.write_all(&len1.to_le_bytes())?;
        w.write_all(&crc1.to_le_bytes())?;
        w.write_all(&bytes1)?;
        w.write_all(&len2.to_le_bytes())?;
        w.write_all(&crc2.to_le_bytes())?;
        w.write_all(&bytes2)?;
        if sync {
            w.flush()?;
            w.get_ref().sync_data()?;
        }
        Ok(lsn2)
    }

    pub fn flush(&self) -> std::io::Result<()> {
        for s in &self.stripes {
            let mut w = s.lock();
            w.flush()?;
            w.get_ref().sync_data()?;
        }
        Ok(())
    }

    pub fn write_checkpoint(&self, active_txs: Vec<TxId>) -> std::io::Result<Lsn> {
        let lsn = self.next_lsn.load(Ordering::Acquire);
        let cp_lsn = self.append(
            WalPayload::Checkpoint {
                checkpoint_lsn: lsn,
                active_txs,
            },
            true,
        )?;
        self.last_checkpoint_lsn.store(cp_lsn, Ordering::Release);
        Ok(cp_lsn)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads all valid CRC32-verified frames from the WAL, truncating any torn tail frame.
    pub fn read_and_truncate_torn_tail(path: impl AsRef<Path>) -> std::io::Result<(Vec<WalFrame>, u64)> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok((Vec::new(), 0));
        }
        let total_len = std::fs::metadata(path)?.len();
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut frames = Vec::new();
        let mut valid_offset: u64 = 0;

        loop {
            let mut hdr = [0u8; 8];
            if reader.read_exact(&mut hdr).is_err() {
                break;
            }
            let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let expected_crc = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
            if len == 0 || len > 64 * 1024 * 1024 {
                break;
            }
            let mut buf = vec![0u8; len];
            if reader.read_exact(&mut buf).is_err() {
                break;
            }
            let mut hasher = Hasher::new();
            hasher.update(&buf);
            if hasher.finalize() != expected_crc {
                // Torn or corrupted tail frame detected via CRC32
                break;
            }
            match bincode::deserialize::<WalFrame>(&buf) {
                Ok(frame) => {
                    frames.push(frame);
                    valid_offset += 8 + len as u64;
                }
                Err(_) => break,
            }
        }

        let truncated = total_len.saturating_sub(valid_offset);
        if truncated > 0 {
            let f = OpenOptions::new().write(true).open(path)?;
            f.set_len(valid_offset)?;
            f.sync_all()?;
        }

        Ok((frames, truncated))
    }

    /// ARIES 3-Phase Recovery:
    /// Phase 1 (Analysis): Identify committed vs. uncommitted transactions.
    /// Phase 2 (Redo): Replay all committed SpliceFrames idempotently.
    /// Phase 3 (Undo): Uncommitted transactions are never applied to Tier 2 (no-steal) and
    ///                 discarded from volatile Tier 1.
    pub fn recover_state(
        path: impl AsRef<Path>,
        base_active: &mut HashMap<ConflictKey, Vec<EdgeVersion>>,
    ) -> std::io::Result<RecoveryStats> {
        let (frames, truncated_bytes) = Self::read_and_truncate_torn_tail(path)?;
        let mut stats = RecoveryStats {
            frames_read: frames.len(),
            truncated_bytes,
            ..Default::default()
        };

        // Phase 1: Analysis
        let mut committed = HashSet::new();
        let mut tx_frames: HashMap<TxId, Vec<&WalPayload>> = HashMap::new();
        let mut all_txs = HashSet::new();

        for f in &frames {
            match &f.payload {
                WalPayload::Begin { tx_id } => {
                    all_txs.insert(*tx_id);
                }
                WalPayload::SpliceFrame { tx_id, .. } => {
                    all_txs.insert(*tx_id);
                    tx_frames.entry(*tx_id).or_default().push(&f.payload);
                }
                WalPayload::Commit { tx_id, .. } => {
                    committed.insert(*tx_id);
                }
                WalPayload::Abort { tx_id } => {
                    all_txs.insert(*tx_id);
                }
                WalPayload::Checkpoint { .. } => {}
            }
        }

        stats.committed_txs = committed.len();
        stats.aborted_txs = all_txs.len().saturating_sub(committed.len());

        // Phase 2: Redo (idempotent replay of committed splice frames in LSN order)
        for f in &frames {
            if let WalPayload::SpliceFrame {
                tx_id,
                key,
                closed_ids,
                watermark_updates,
                inserted,
            } = &f.payload
            {
                if !committed.contains(tx_id) {
                    stats.undone_splices += 1;
                    continue;
                }
                let list = base_active.entry(*key).or_default();
                let close_set: HashSet<VersionId> = closed_ids.iter().map(|(id, _)| *id).collect();
                // Remove closed active records (or mark closed)
                list.retain(|e| !close_set.contains(&e.id));
                // Apply Case D watermark updates idempotently
                for (vid, new_ver) in watermark_updates {
                    if let Some(rec) = list.iter_mut().find(|e| e.id == *vid) {
                        if *new_ver > rec.t_ver {
                            rec.t_ver = *new_ver;
                        }
                    }
                }
                // Insert new active records idempotently
                let existing_ids: HashSet<VersionId> = list.iter().map(|e| e.id).collect();
                for rec in inserted {
                    if !existing_ids.contains(&rec.id) {
                        list.push(rec.clone());
                    }
                }
                stats.redone_splices += 1;
            }
        }

        // Reset file position to end
        let _ = SeekFrom::End(0);
        Ok(stats)
    }
}
