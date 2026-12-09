use bi_srtree::baselines::append_only::AppendOnlyLog;
use bi_srtree::baselines::inplace_crud::InPlaceCrudGraph;
use bi_srtree::model::{ConflictKey, EdgeVersion, T_MAX};
use bi_srtree::tx::wal::WalManager;
use bi_srtree::BiSRTreeEngine;
use clap::Parser;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long, default_value_t = 1_000_000)]
    events: usize,
    #[arg(long, default_value_t = 100_000)]
    keys: u64,
    #[arg(long, default_value_t = 0.60)]
    dup: f64,
    #[arg(long, default_value_t = 0.20)]
    late: f64,
    #[arg(long, default_value = "100000,250000,500000,1000000")]
    wal_lengths: String,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "results/exp4_storage_wal.json")]
    out: PathBuf,
}

#[derive(Serialize)]
struct BloatRow {
    config: String,
    versions: usize,
    disk_mb: f64,
    reduction_vs_append: f64,
}

#[derive(Serialize)]
struct WalRecoveryRow {
    wal_frames: usize,
    wal_mb: f64,
    tier1_load_s: f64,
    redo_undo_s: f64,
    total_s: f64,
    torn_bytes_truncated: u64,
}

#[derive(Serialize)]
struct Exp4Report {
    events: usize,
    bloat: Vec<BloatRow>,
    wal_recovery: Vec<WalRecoveryRow>,
    #[serde(rename = "_provenance")]
    provenance: bi_srtree::Provenance,
}

fn main() -> std::io::Result<()> {
    let args = Args::parse();
    if let Some(p) = args.out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let work_dir = std::env::temp_dir().join(format!("bench_storage_{}", args.seed));
    let _ = std::fs::remove_dir_all(&work_dir);

    let neo4j = InPlaceCrudGraph::new();
    let append_only = AppendOnlyLog::open(work_dir.join("append.log"))?;
    let bi_no_cover = BiSRTreeEngine::open(work_dir.join("bi_nocover"), 2048, false, false, false)?;
    let bi_cover = BiSRTreeEngine::open(work_dir.join("bi_cover"), 2048, true, false, false)?;

    let mut rng = StdRng::seed_from_u64(args.seed);
    let mut last_val = vec![1u64; args.keys as usize];
    let mut last_vs = vec![0i64; args.keys as usize];

    for i in 0..args.events {
        let u = rng.gen_range(0..args.keys);
        let idx = u as usize;
        let is_dup = rng.gen::<f64>() < args.dup;
        let is_late = !is_dup && rng.gen::<f64>() < args.late && last_vs[idx] > 10;

        let (val, vs, ve) = if is_dup {
            (last_val[idx], last_vs[idx], T_MAX)
        } else if is_late {
            let nv = last_val[idx] + 1;
            let s = rng.gen_range(0..last_vs[idx]);
            let e = s + rng.gen_range(1..15);
            (nv, s, e)
        } else {
            let nv = last_val[idx] + 1;
            let s = last_vs[idx] + rng.gen_range(5..20);
            last_val[idx] = nv;
            last_vs[idx] = s;
            (nv, s, T_MAX)
        };

        let key = ConflictKey::new(u, 1);
        let phys = (i as u64) + 1;
        neo4j.update(key, val, vs, ve, phys);
        append_only.append(key, val, vs, ve, phys)?;
        bi_no_cover.update(key, val, vs, ve, phys)?;
        bi_cover.update(key, val, vs, ve, phys)?;
    }

    let append_mb = append_only.disk_bytes.load(std::sync::atomic::Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
    let neo_vers = neo4j.version_count();
    let neo_mb = (neo_vers as f64 * 640.0) / (1024.0 * 1024.0);

    let nocover_vers = bi_no_cover.total_versions();
    let cover_vers = bi_cover.total_versions();

    // Compact / Coalesce
    for u in 0..args.keys {
        bi_cover.compact_key(ConflictKey::new(u, 1))?;
    }
    let coal_vers: usize = (0..args.keys)
        .map(|u| bi_cover.collect_all_records_for_key(&ConflictKey::new(u, 1)).unwrap().len())
        .sum();

    #[cfg(feature = "rocksdb-backend")]
    let (nocover_mb, cover_mb, coal_mb) = {
        use bi_srtree::index::rocksdb_store::RocksDbTier2Store;
        let r_nocover = RocksDbTier2Store::open(work_dir.join("rdb_nocover"), false).unwrap();
        let r_cover = RocksDbTier2Store::open(work_dir.join("rdb_cover"), false).unwrap();
        for u in 0..args.keys {
            let k = ConflictKey::new(u, 1);
            let recs_nc = bi_no_cover.collect_all_records_for_key(&k)?;
            if !recs_nc.is_empty() {
                r_nocover.put_batch(&recs_nc).unwrap();
            }
            let recs_c = bi_cover.collect_all_records_for_key(&k)?;
            if !recs_c.is_empty() {
                r_cover.put_batch(&recs_c).unwrap();
            }
        }
        let nc_mb = r_nocover.disk_bytes() as f64 / (1024.0 * 1024.0);
        let c_mb_pre = r_cover.disk_bytes() as f64 / (1024.0 * 1024.0);
        let (_, _) = r_cover.compact_and_coalesce().unwrap();
        let c_mb_post = r_cover.disk_bytes() as f64 / (1024.0 * 1024.0);
        (nc_mb, c_mb_pre, c_mb_post)
    };

    #[cfg(not(feature = "rocksdb-backend"))]
    let (nocover_mb, cover_mb, coal_mb) = {
        let nc_mb = (bi_no_cover.total_disk_bytes() as f64 + bi_no_cover.tier1.estimated_dram_bytes() as f64) / (1024.0 * 1024.0);
        let c_mb = (bi_cover.total_disk_bytes() as f64 + bi_cover.tier1.estimated_dram_bytes() as f64) / (1024.0 * 1024.0);
        let cl_mb = (bi_cover.total_disk_bytes() as f64 * (coal_vers as f64 / cover_vers.max(1) as f64)
            + bi_cover.tier1.estimated_dram_bytes() as f64)
            / (1024.0 * 1024.0);
        (nc_mb, c_mb, cl_mb)
    };

    let bloat = vec![
        BloatRow {
            config: "In-Place CRUD Proxy (est. 640 B/rec)".into(),
            versions: neo_vers,
            disk_mb: (neo_mb * 10.0).round() / 10.0,
            reduction_vs_append: 0.0,
        },
        BloatRow {
            config: "Append-Only Event Sourcing".into(),
            versions: args.events,
            disk_mb: (append_mb * 10.0).round() / 10.0,
            reduction_vs_append: 1.0,
        },
        BloatRow {
            config: "Bi-SRTree (w/o Cover-Set)".into(),
            versions: nocover_vers,
            disk_mb: (nocover_mb * 10.0).round() / 10.0,
            reduction_vs_append: ((append_mb / nocover_mb.max(0.01)) * 10.0).round() / 10.0,
        },
        BloatRow {
            config: "Bi-SRTree (Cover-Set only)".into(),
            versions: cover_vers,
            disk_mb: (cover_mb * 10.0).round() / 10.0,
            reduction_vs_append: ((append_mb / cover_mb.max(0.01)) * 10.0).round() / 10.0,
        },
        BloatRow {
            config: "Bi-SRTree (Cover-Set + Coalesc.)".into(),
            versions: coal_vers,
            disk_mb: (coal_mb * 10.0).round() / 10.0,
            reduction_vs_append: ((append_mb / coal_mb.max(0.01)) * 10.0).round() / 10.0,
        },
    ];

    // WAL Crash Recovery Benchmark
    let wal_lengths: Vec<usize> = args
        .wal_lengths
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let mut wal_recovery = Vec::new();

    for &nframes in &wal_lengths {
        let wdir = work_dir.join(format!("wal_{}", nframes));
        let _ = std::fs::remove_dir_all(&wdir);
        let engine = BiSRTreeEngine::open(&wdir, 1024, true, true, false)?;
        for i in 0..nframes {
            let key = ConflictKey::new((i as u64) % 10000, 1);
            engine.update(key, (i as u64) + 1, (i as i64) * 2, T_MAX, (i as u64) + 1)?;
        }
        if let Some(wal) = &engine.wal {
            wal.flush()?;
        }
        let wal_path = wdir.join("engine.wal");
        let snap = engine.snapshot_tier1();
        let snap_bytes = bincode::serialize(&snap).unwrap();
        let snap_path = wdir.join("tier1.snap");
        std::fs::write(&snap_path, &snap_bytes)?;
        drop(engine);

        // Append torn bytes at WAL tail
        {
            let mut f = OpenOptions::new().append(true).open(&wal_path)?;
            f.write_all(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02])?;
        }
        let wal_mb = std::fs::metadata(&wal_path)?.len() as f64 / (1024.0 * 1024.0);

        let t0 = Instant::now();
        let raw_snap = std::fs::read(&snap_path)?;
        let mut base_state: HashMap<ConflictKey, Vec<EdgeVersion>> = bincode::deserialize(&raw_snap).unwrap();
        let t1_s = t0.elapsed().as_secs_f64();

        let t1 = Instant::now();
        let stats = WalManager::recover_state(&wal_path, &mut base_state)?;
        let redo_s = t1.elapsed().as_secs_f64();

        wal_recovery.push(WalRecoveryRow {
            wal_frames: nframes,
            wal_mb: (wal_mb * 10.0).round() / 10.0,
            tier1_load_s: (t1_s * 1000.0).round() / 1000.0,
            redo_undo_s: (redo_s * 1000.0).round() / 1000.0,
            total_s: ((t1_s + redo_s) * 1000.0).round() / 1000.0,
            torn_bytes_truncated: stats.truncated_bytes,
        });
        let _ = std::fs::remove_dir_all(&wdir);
    }

    let report = Exp4Report {
        events: args.events,
        bloat,
        wal_recovery,
        provenance: bi_srtree::Provenance::capture(
            args.seed,
            "Bi-SRTree footprints use real on-disk RocksDB SSTables when built with --features rocksdb-backend; CRUD proxy is a 640 B/rec estimate.",
        ),
    };
    std::fs::write(&args.out, serde_json::to_string_pretty(&report).unwrap())?;
    println!("Exp 4 Storage & WAL saved to {}", args.out.display());
    for b in &report.bloat {
        println!("{:32} | vers={:9} | size={:7.1}MB | red={:.1}x", b.config, b.versions, b.disk_mb, b.reduction_vs_append);
    }
    for w in &report.wal_recovery {
        println!("WAL {:7} frames ({:.1}MB) | T1={:.3}s | Redo={:.3}s | Total={:.3}s", w.wal_frames, w.wal_mb, w.tier1_load_s, w.redo_undo_s, w.total_s);
    }

    let _ = std::fs::remove_dir_all(&work_dir);
    Ok(())
}
