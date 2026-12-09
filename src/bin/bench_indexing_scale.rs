use bi_srtree::baselines::btree_1d::BTree1D;
use bi_srtree::baselines::monolithic_rtree::MonolithicRStarTree;
use bi_srtree::model::{ConflictKey, TimePoint, T_MAX};
use bi_srtree::BiSRTreeEngine;
use clap::Parser;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser, Debug)]
struct Args {
    /// Comma-separated scale points (e.g., 1000000,2000000,5000000,10000000)
    #[arg(long, default_value = "1000000,2000000,5000000,10000000")]
    scales: String,
    #[arg(long, default_value_t = 100000)]
    keys: u64,
    #[arg(long, default_value_t = 10000)]
    queries: usize,
    #[arg(long, default_value_t = 0.20)]
    late: f64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "results/exp2_indexing_scale.json")]
    out: PathBuf,
}

#[derive(Serialize)]
struct LatencyStats {
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    avg_page_reads: f64,
}

#[derive(Serialize)]
struct ScalePointResult {
    scale: usize,
    bisrtree_dram_mb: f64,
    mono_rtree_inf_mbr_pct: f64,
    active_lookup: IndexComparison,
    historical_as_of: IndexComparison,
    range_scan_10pct: IndexComparison,
    #[serde(rename = "_provenance")]
    provenance: bi_srtree::Provenance,
}

#[derive(Serialize)]
struct IndexComparison {
    bisrtree: LatencyStats,
    mono_rtree: LatencyStats,
    btree_1d: LatencyStats,
}

fn compute_stats(mut lat_ms: Vec<f64>, page_reads: u64, nq: usize) -> LatencyStats {
    lat_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let idx = |p: f64| -> usize { ((lat_ms.len() as f64) * p).min((lat_ms.len() - 1) as f64) as usize };
    LatencyStats {
        p50_ms: (lat_ms[idx(0.50)] * 1000.0).round() / 1000.0,
        p95_ms: (lat_ms[idx(0.95)] * 1000.0).round() / 1000.0,
        p99_ms: (lat_ms[idx(0.99)] * 1000.0).round() / 1000.0,
        avg_page_reads: (page_reads as f64 / nq.max(1) as f64 * 100.0).round() / 100.0,
    }
}

fn main() -> std::io::Result<()> {
    let args = Args::parse();
    if let Some(p) = args.out.parent() {
        std::fs::create_dir_all(p)?;
    }

    let scales: Vec<usize> = args
        .scales
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();

    let mut results = Vec::new();
    for &scale in &scales {
        let work_dir = std::env::temp_dir().join(format!("bench_idx_{}_{}", scale, args.seed));
        let _ = std::fs::remove_dir_all(&work_dir);

        // Use small page cache (64 pages = 1MB) to force cold-disk reads on historical queries
        let bisrtree = BiSRTreeEngine::open(work_dir.join("bi"), 64, true, false, false)?;
        let mono = MonolithicRStarTree::open(work_dir.join("mono.pages"), 64)?;
        let btree1d = BTree1D::open(work_dir.join("bt1d.pages"), 64)?;

        let mut rng = StdRng::seed_from_u64(args.seed);
        let mut last_vs = vec![0i64; args.keys as usize];
        let mut hist_points: Vec<(ConflictKey, TimePoint, TimePoint)> = Vec::with_capacity(args.queries);

        for i in 0..scale {
            let u = rng.gen_range(0..args.keys);
            let key = ConflictKey::new(u, 1);
            let val = (i as u64) + 1;
            let is_late = rng.gen::<f64>() < args.late && last_vs[u as usize] > 20;
            let (vs, ve) = if is_late {
                let s = rng.gen_range(0..last_vs[u as usize] - 5);
                (s, s + rng.gen_range(2..12))
            } else {
                let s = last_vs[u as usize] + rng.gen_range(5..15);
                last_vs[u as usize] = s;
                (s, T_MAX)
            };
            let phys = (i as u64) + 1;
            let (xs, _) = bisrtree.update(key, val, vs, ve, phys)?;
            mono.update(key, val, vs, ve, phys)?;
            btree1d.update(key, val, vs, ve, phys)?;

            if hist_points.len() < args.queries && i > scale / 10 && i % (scale / args.queries).max(1) == 0 {
                hist_points.push((key, vs + 1, xs + 1));
            }
        }
        while hist_points.len() < args.queries {
            let u = rng.gen_range(0..args.keys);
            hist_points.push((ConflictKey::new(u, 1), 10, 100));
        }

        let t_now_v = last_vs.iter().copied().max().unwrap_or(1000) + 5;
        let t_now_x = bisrtree.hlc.current() + 5;

        // Drop caches prior to cold historical measurements
        bisrtree.drop_caches();
        mono.drop_caches();
        btree1d.drop_caches();

        // 1. Active Point Lookups
        bisrtree.reset_io_counters();
        mono.reset_io_counters();
        btree1d.reset_io_counters();
        let mut bi_lat = Vec::with_capacity(args.queries);
        let mut mo_lat = Vec::with_capacity(args.queries);
        let mut bt_lat = Vec::with_capacity(args.queries);
        for _ in 0..args.queries {
            let key = ConflictKey::new(rng.gen_range(0..args.keys), 1);
            let t0 = Instant::now();
            let _ = bisrtree.lookup_as_of(&key, t_now_v, t_now_x)?;
            bi_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let _ = mono.lookup_as_of(&key, t_now_v, t_now_x)?;
            mo_lat.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let _ = btree1d.lookup_as_of(&key, t_now_v, t_now_x)?;
            bt_lat.push(t2.elapsed().as_secs_f64() * 1000.0);
        }
        let active_cmp = IndexComparison {
            bisrtree: compute_stats(bi_lat, bisrtree.total_disk_page_reads(), args.queries),
            mono_rtree: compute_stats(mo_lat, mono.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
            btree_1d: compute_stats(bt_lat, btree1d.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
        };

        // 2. Historical AS OF Queries (Cold Tier 2)
        bisrtree.drop_caches();
        mono.drop_caches();
        btree1d.drop_caches();
        bisrtree.reset_io_counters();
        mono.reset_io_counters();
        btree1d.reset_io_counters();
        let mut bi_lat = Vec::with_capacity(args.queries);
        let mut mo_lat = Vec::with_capacity(args.queries);
        let mut bt_lat = Vec::with_capacity(args.queries);
        for &(key, tv, tx) in &hist_points {
            let t0 = Instant::now();
            let _ = bisrtree.lookup_as_of(&key, tv, tx)?;
            bi_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let _ = mono.lookup_as_of(&key, tv, tx)?;
            mo_lat.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let _ = btree1d.lookup_as_of(&key, tv, tx)?;
            bt_lat.push(t2.elapsed().as_secs_f64() * 1000.0);
        }
        let hist_cmp = IndexComparison {
            bisrtree: compute_stats(bi_lat, bisrtree.total_disk_page_reads(), args.queries),
            mono_rtree: compute_stats(mo_lat, mono.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
            btree_1d: compute_stats(bt_lat, btree1d.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
        };

        // 3. Valid-Time Range Scans (10% window)
        bisrtree.drop_caches();
        mono.drop_caches();
        btree1d.drop_caches();
        bisrtree.reset_io_counters();
        mono.reset_io_counters();
        btree1d.reset_io_counters();
        let mut bi_lat = Vec::with_capacity(args.queries);
        let mut mo_lat = Vec::with_capacity(args.queries);
        let mut bt_lat = Vec::with_capacity(args.queries);
        let win = (t_now_v / 10).max(10);
        for &(key, tv, tx) in &hist_points {
            let t0 = Instant::now();
            let _ = bisrtree.range_scan_as_of(&key, tv, tv + win, tx)?;
            bi_lat.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let _ = mono.range_scan_as_of(&key, tv, tv + win, tx)?;
            mo_lat.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let _ = btree1d.range_scan_as_of(&key, tv, tv + win, tx)?;
            bt_lat.push(t2.elapsed().as_secs_f64() * 1000.0);
        }
        let range_cmp = IndexComparison {
            bisrtree: compute_stats(bi_lat, bisrtree.total_disk_page_reads(), args.queries),
            mono_rtree: compute_stats(mo_lat, mono.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
            btree_1d: compute_stats(bt_lat, btree1d.disk_page_reads.load(std::sync::atomic::Ordering::Relaxed), args.queries),
        };

        let dram_mb = bisrtree.tier1.estimated_dram_bytes() as f64 / (1024.0 * 1024.0);
        let inf_mbr = mono.infinite_mbr_fraction() * 100.0;
        println!(
            "Scale {:8} | Hist AS OF P95: Bi={:.3}ms ({:.2}pg) vs R*={:.3}ms ({:.2}pg, infMBR={:.1}%) vs B+={:.3}ms | DRAM={:.2}MB",
            scale,
            hist_cmp.bisrtree.p95_ms, hist_cmp.bisrtree.avg_page_reads,
            hist_cmp.mono_rtree.p95_ms, hist_cmp.mono_rtree.avg_page_reads, inf_mbr,
            hist_cmp.btree_1d.p95_ms, dram_mb
        );

        results.push(ScalePointResult {
            scale,
            bisrtree_dram_mb: (dram_mb * 100.0).round() / 100.0,
            mono_rtree_inf_mbr_pct: (inf_mbr * 10.0).round() / 10.0,
            active_lookup: active_cmp,
            historical_as_of: hist_cmp,
            range_scan_10pct: range_cmp,
            provenance: bi_srtree::Provenance::capture(args.seed, "Cold-disk indexing scale benchmark"),
        });

        let _ = std::fs::remove_dir_all(&work_dir);
    }

    std::fs::write(&args.out, serde_json::to_string_pretty(&results).unwrap())?;
    println!("Exp 2 Indexing Scale saved to {}", args.out.display());
    Ok(())
}
