use bi_srtree::baselines::inplace_crud::InPlaceCrudGraph;
use bi_srtree::baselines::monolithic_rtree::MonolithicRStarTree;
use bi_srtree::baselines::single_temporal::SingleTemporalKg;
use bi_srtree::model::{ConflictKey, T_MAX};
use bi_srtree::BiSRTreeEngine;
use clap::Parser;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long, default_value_t = 100_000)]
    keys: u64,
    #[arg(long, default_value_t = 80_000)]
    ops_per_run: usize,
    #[arg(long, default_value = "1,4,8,16,32,64")]
    threads: String,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "results/exp3_concurrency.json")]
    out: PathBuf,
    #[arg(long, default_value_t = false)]
    ablation_only: bool,
}

#[derive(Serialize)]
struct LatenessPoint {
    late_pct: usize,
    bisrtree_kops: f64,
    mono_rtree_kops: f64,
    crud_proxy_kops: f64,
    single_temp_proxy_kops: f64,
}

#[derive(Serialize)]
struct ThreadScalingPoint {
    threads: usize,
    bi_theta_0_0_kops: f64,
    bi_theta_0_8_kops: f64,
    bi_theta_1_2_kops: f64,
    mono_theta_0_0_kops: f64,
}

#[derive(Serialize)]
struct MixedRwResult {
    writers_only_kops: f64,
    writers_with_32_readers_kops: f64,
    degradation_pct: f64,
}

#[derive(Serialize)]
struct WriteSkewAudit {
    strict_2pl_anomalies: usize,
    snapshot_isolation_anomalies: usize,
}

#[derive(Serialize)]
struct WalStripePoint {
    threads: usize,
    wal_1_sync_t2_kops: f64,
    wal_64_sync_t2_kops: f64,
    wal_64_migbuf_kops: f64,
    speedup_full_vs_1: f64,
}

#[derive(Serialize)]
struct WalAblationReport {
    keys: u64,
    ops_per_run: usize,
    late_ratio: f64,
    theta: f64,
    wal_stripe_ablation: Vec<WalStripePoint>,
    #[serde(rename = "_provenance")]
    provenance: bi_srtree::Provenance,
}

#[derive(Serialize)]
struct Exp3Report {
    lateness_sensitivity: Vec<LatenessPoint>,
    thread_scaling: Vec<ThreadScalingPoint>,
    mixed_rw: MixedRwResult,
    write_skew_audit: WriteSkewAudit,
    wal_stripe_ablation: Vec<WalStripePoint>,
    #[serde(rename = "_provenance")]
    provenance: bi_srtree::Provenance,
}

fn build_zipf_cdf(n: u64, theta: f64) -> Vec<f64> {
    if theta <= 0.0 {
        return Vec::new();
    }
    let mut cdf = Vec::with_capacity(n as usize);
    let mut sum = 0.0f64;
    for i in 1..=n {
        sum += 1.0 / (i as f64).powf(theta);
        cdf.push(sum);
    }
    for v in &mut cdf {
        *v /= sum;
    }
    cdf
}

fn sample_key(rng: &mut StdRng, n: u64, cdf: &[f64]) -> u64 {
    if cdf.is_empty() {
        return rng.gen_range(0..n);
    }
    let u: f64 = rng.gen();
    match cdf.binary_search_by(|p| p.partial_cmp(&u).unwrap()) {
        Ok(i) => i as u64,
        Err(i) => (i as u64).min(n - 1),
    }
}

fn run_bisrtree_threads(
    threads: usize,
    total_ops: usize,
    keys: u64,
    late_ratio: f64,
    theta: f64,
    seed: u64,
) -> std::io::Result<f64> {
    run_bisrtree_threads_striped(threads, total_ops, keys, late_ratio, theta, seed, 1, false)
}

fn run_bisrtree_threads_striped(
    threads: usize,
    total_ops: usize,
    keys: u64,
    late_ratio: f64,
    theta: f64,
    seed: u64,
    wal_stripes: usize,
    enable_migbuf: bool,
) -> std::io::Result<f64> {
    let dir = std::env::temp_dir().join(format!("conc_bi_{}_{}_{}_ws{}_mb{}", threads, theta, seed, wal_stripes, enable_migbuf as u8));
    let _ = std::fs::remove_dir_all(&dir);
    let engine = Arc::new(BiSRTreeEngine::open_with_wal_stripes(&dir, 4096, true, true, false, wal_stripes, enable_migbuf)?);
    let cdf = Arc::new(build_zipf_cdf(keys, theta));
    let ops_per_t = (total_ops / threads).max(1);

    let t0 = Instant::now();
    let mut handles = Vec::with_capacity(threads);
    for tid in 0..threads {
        let eng = Arc::clone(&engine);
        let cdf_ref = Arc::clone(&cdf);
        handles.push(thread::spawn(move || {
            let mut rng = StdRng::seed_from_u64(seed + tid as u64 * 997);
            for i in 0..ops_per_t {
                let u = sample_key(&mut rng, keys, &cdf_ref);
                let is_late = rng.gen::<f64>() < late_ratio;
                let (vs, ve) = if is_late {
                    let s = rng.gen_range(1..1000);
                    (s, s + rng.gen_range(2..15))
                } else {
                    (1000 + (i as i64) * 5, T_MAX)
                };
                let _ = eng.update(ConflictKey::new(u, 1), (i as u64) + 1, vs, ve, (i as u64) + 1);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let dt = t0.elapsed().as_secs_f64();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(((ops_per_t * threads) as f64 / dt) / 1000.0)
}

fn run_mono_threads(
    threads: usize,
    total_ops: usize,
    keys: u64,
    late_ratio: f64,
    seed: u64,
) -> std::io::Result<f64> {
    let dir = std::env::temp_dir().join(format!("conc_mo_{}_{}", threads, seed));
    let _ = std::fs::remove_dir_all(&dir);
    let mono = Arc::new(MonolithicRStarTree::open(dir.join("mono.pages"), 4096)?);
    let ops_per_t = (total_ops / threads).max(1);

    let t0 = Instant::now();
    let mut handles = Vec::with_capacity(threads);
    for tid in 0..threads {
        let m = Arc::clone(&mono);
        handles.push(thread::spawn(move || {
            let mut rng = StdRng::seed_from_u64(seed + tid as u64 * 997);
            for i in 0..ops_per_t {
                let u = rng.gen_range(0..keys);
                let is_late = rng.gen::<f64>() < late_ratio;
                let (vs, ve) = if is_late {
                    let s = rng.gen_range(1..1000);
                    (s, s + rng.gen_range(2..15))
                } else {
                    (1000 + (i as i64) * 5, T_MAX)
                };
                let _ = m.update(ConflictKey::new(u, 1), (i as u64) + 1, vs, ve, (i as u64) + 1);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let dt = t0.elapsed().as_secs_f64();
    let _ = std::fs::remove_dir_all(&dir);
    Ok(((ops_per_t * threads) as f64 / dt) / 1000.0)
}

fn main() -> std::io::Result<()> {
    let args = Args::parse();
    if let Some(p) = args.out.parent() {
        std::fs::create_dir_all(p)?;
    }

    let thread_list: Vec<usize> = args.threads.split(',').filter_map(|s| s.trim().parse().ok()).collect();

    if args.ablation_only {
        let mut wal_stripe_ablation = Vec::new();
        for &nt in &thread_list {
            let s1 = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 1, false)?;
            let s64 = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 64, false)?;
            let s64_mb = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 64, true)?;
            let sp = if s1 > 0.0 { s64_mb / s1 } else { 1.0 };
            println!("WAL Ablation | T={:2} | 1s+syncT2={:.1}K | 64s+syncT2={:.1}K | 64s+MigBuf={:.1}K | full/1s={:.2}x", nt, s1, s64, s64_mb, sp);
            wal_stripe_ablation.push(WalStripePoint {
                threads: nt,
                wal_1_sync_t2_kops: (s1 * 10.0).round() / 10.0,
                wal_64_sync_t2_kops: (s64 * 10.0).round() / 10.0,
                wal_64_migbuf_kops: (s64_mb * 10.0).round() / 10.0,
                speedup_full_vs_1: (sp * 100.0).round() / 100.0,
            });
        }
        let report = WalAblationReport {
            keys: args.keys,
            ops_per_run: args.ops_per_run,
            late_ratio: 0.20,
            theta: 0.0,
            wal_stripe_ablation,
            provenance: bi_srtree::Provenance::capture(
                args.seed,
                "Per-stripe WAL and Migration Buffer ablation (1-stripe+syncT2 vs 64-stripe+syncT2 vs 64-stripe+64-shard Migration Buffer) under uniform keys (theta=0.0, delta_late=20%) with key-level Strict 2PL enabled.",
            ),
        };
        std::fs::write(&args.out, serde_json::to_string_pretty(&report).unwrap())?;
        println!("WAL Stripe Ablation saved to {}", args.out.display());
        return Ok(());
    }

    // 1. Out-of-order lateness sensitivity (16 threads, theta = 0.0)
    let mut lateness_sensitivity = Vec::new();
    for late_pct in [0usize, 10, 20, 30, 40, 50] {
        let lr = late_pct as f64 / 100.0;
        let bi_k = run_bisrtree_threads(16, args.ops_per_run, args.keys, lr, 0.0, args.seed)?;
        let mo_k = run_mono_threads(16, args.ops_per_run / 2, args.keys, lr, args.seed)?;

        // Neo4j & Graphiti at 16 threads
        let neo = Arc::new(InPlaceCrudGraph::new());
        let t0 = Instant::now();
        let mut hs = Vec::new();
        let ops_t = args.ops_per_run / 16;
        for tid in 0..16 {
            let n = Arc::clone(&neo);
            hs.push(thread::spawn(move || {
                let mut rng = StdRng::seed_from_u64(args.seed + tid as u64);
                for i in 0..ops_t {
                    n.update(ConflictKey::new(rng.gen_range(0..args.keys), 1), i as u64, 10, T_MAX, i as u64);
                }
            }));
        }
        for h in hs { h.join().unwrap(); }
        let neo_k = ((ops_t * 16) as f64 / t0.elapsed().as_secs_f64()) / 1000.0;

        let gr = Arc::new(SingleTemporalKg::new());
        let t1 = Instant::now();
        let mut hs2 = Vec::new();
        for tid in 0..16 {
            let g = Arc::clone(&gr);
            hs2.push(thread::spawn(move || {
                let mut rng = StdRng::seed_from_u64(args.seed + tid as u64);
                for i in 0..ops_t {
                    let s = if rng.gen::<f64>() < lr { rng.gen_range(1..1000) } else { 1000 + i as i64 };
                    g.update(ConflictKey::new(rng.gen_range(0..args.keys), 1), i as u64, s, T_MAX, i as u64);
                }
            }));
        }
        for h in hs2 { h.join().unwrap(); }
        let gr_k = ((ops_t * 16) as f64 / t1.elapsed().as_secs_f64()) / 1000.0;

        println!("Late {:2}% | Bi={:.1}K | MonoR*={:.1}K | CRUDProxy={:.1}K | SingleTempProxy={:.1}K", late_pct, bi_k, mo_k, neo_k, gr_k);
        lateness_sensitivity.push(LatenessPoint {
            late_pct,
            bisrtree_kops: (bi_k * 10.0).round() / 10.0,
            mono_rtree_kops: (mo_k * 10.0).round() / 10.0,
            crud_proxy_kops: (neo_k * 10.0).round() / 10.0,
            single_temp_proxy_kops: (gr_k * 10.0).round() / 10.0,
        });
    }

    // 2. Thread scaling (1..64 threads, late=20%, theta in {0.0, 0.8, 1.2})
    let mut thread_scaling = Vec::new();
    let mut wal_stripe_ablation = Vec::new();
    for &nt in &thread_list {
        let b0 = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 1, false)?;
        let b0_s64 = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 64, false)?;
        let b0_s64_mb = run_bisrtree_threads_striped(nt, args.ops_per_run, args.keys, 0.20, 0.0, args.seed, 64, true)?;
        let b8 = run_bisrtree_threads(nt, args.ops_per_run, args.keys, 0.20, 0.8, args.seed)?;
        let b12 = run_bisrtree_threads(nt, args.ops_per_run, args.keys, 0.20, 1.2, args.seed)?;
        let m0 = run_mono_threads(nt, args.ops_per_run / 2, args.keys, 0.20, args.seed)?;
        let sp = if b0 > 0.0 { b0_s64_mb / b0 } else { 1.0 };
        println!("Threads {:2} | Bi(0.0,1s)={:.1}K | Bi(0.0,64s)={:.1}K | Bi(0.0,64s+MB)={:.1}K | Bi(0.8)={:.1}K | Bi(1.2)={:.1}K | Mono(0.0)={:.1}K", nt, b0, b0_s64, b0_s64_mb, b8, b12, m0);
        thread_scaling.push(ThreadScalingPoint {
            threads: nt,
            bi_theta_0_0_kops: (b0 * 10.0).round() / 10.0,
            bi_theta_0_8_kops: (b8 * 10.0).round() / 10.0,
            bi_theta_1_2_kops: (b12 * 10.0).round() / 10.0,
            mono_theta_0_0_kops: (m0 * 10.0).round() / 10.0,
        });
        wal_stripe_ablation.push(WalStripePoint {
            threads: nt,
            wal_1_sync_t2_kops: (b0 * 10.0).round() / 10.0,
            wal_64_sync_t2_kops: (b0_s64 * 10.0).round() / 10.0,
            wal_64_migbuf_kops: (b0_s64_mb * 10.0).round() / 10.0,
            speedup_full_vs_1: (sp * 100.0).round() / 100.0,
        });
    }

    // 3. Mixed 32 writers + 32 lock-free historical readers
    let w_only = run_bisrtree_threads(32, args.ops_per_run, args.keys, 0.20, 0.8, args.seed + 1)?;
    let dir_rw = std::env::temp_dir().join(format!("conc_rw_{}", args.seed));
    let _ = std::fs::remove_dir_all(&dir_rw);
    let eng_rw = Arc::new(BiSRTreeEngine::open(&dir_rw, 4096, true, false, false)?);
    let cdf_rw = Arc::new(build_zipf_cdf(args.keys, 0.8));
    let ops_w = args.ops_per_run / 32;
    let t0 = Instant::now();
    let mut hs_rw = Vec::new();
    for tid in 0..32 {
        let e = Arc::clone(&eng_rw);
        let c = Arc::clone(&cdf_rw);
        hs_rw.push(thread::spawn(move || {
            let mut rng = StdRng::seed_from_u64(args.seed + tid as u64);
            for i in 0..ops_w {
                let u = sample_key(&mut rng, args.keys, &c);
                let _ = e.update(ConflictKey::new(u, 1), i as u64, 1000 + i as i64, T_MAX, i as u64);
            }
        }));
    }
    for tid in 0..32 {
        let e = Arc::clone(&eng_rw);
        hs_rw.push(thread::spawn(move || {
            let mut rng = StdRng::seed_from_u64(args.seed + 1000 + tid as u64);
            for _ in 0..ops_w {
                let u = rng.gen_range(0..args.keys);
                let _ = e.lookup_as_of(&ConflictKey::new(u, 1), 1050, 50);
            }
        }));
    }
    for h in hs_rw { h.join().unwrap(); }
    let w_with_r = ((ops_w * 32) as f64 / t0.elapsed().as_secs_f64()) / 1000.0;
    let deg_pct = ((w_only - w_with_r) / w_only.max(0.01) * 100.0).max(0.0);
    let _ = std::fs::remove_dir_all(&dir_rw);

    // 4. Strict 2PL vs Snapshot Isolation write-skew audit (high-overlap, hot-key schedule)
    let audit_run = |serializable: bool| -> usize {
        let d = std::env::temp_dir().join(format!("audit_skew_{}_{}", serializable, args.seed));
        let _ = std::fs::remove_dir_all(&d);
        let mut eng = BiSRTreeEngine::open(&d, 256, true, false, false).unwrap();
        eng.set_serializable_locking(serializable);
        let eng = Arc::new(eng);
        let mut hs = Vec::new();
        for tid in 0..16 {
            let e = Arc::clone(&eng);
            hs.push(thread::spawn(move || {
                let mut rng = StdRng::seed_from_u64(args.seed + tid as u64);
                for i in 0..2000 {
                    let u = rng.gen_range(0..8);
                    let s = rng.gen_range(0..30);
                    let _ = e.update(ConflictKey::new(u, 1), (i as u64) + 1 + (tid as u64) * 10000, s, s + 25, (i as u64) + 1);
                }
            }));
        }
        for h in hs { h.join().unwrap(); }
        let mut anomalies = 0usize;
        for u in 0..8 {
            let recs = eng.collect_all_records_for_key(&ConflictKey::new(u, 1)).unwrap();
            for (i, a) in recs.iter().enumerate() {
                for b in &recs[i + 1..] {
                    if a.rect().overlaps_rect(&b.rect()) {
                        anomalies += 1;
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&d);
        anomalies
    };

    let s2pl_anom = audit_run(true);
    let si_anom = audit_run(false);
    println!("Write-Skew Audit | Strict 2PL anomalies={} | Snapshot Isolation anomalies={}", s2pl_anom, si_anom);

    let report = Exp3Report {
        lateness_sensitivity,
        thread_scaling,
        mixed_rw: MixedRwResult {
            writers_only_kops: (w_only * 10.0).round() / 10.0,
            writers_with_32_readers_kops: (w_with_r * 10.0).round() / 10.0,
            degradation_pct: (deg_pct * 10.0).round() / 10.0,
        },
        write_skew_audit: WriteSkewAudit {
            strict_2pl_anomalies: s2pl_anom,
            snapshot_isolation_anomalies: si_anom,
        },
        wal_stripe_ablation,
        provenance: bi_srtree::Provenance::capture(
            args.seed,
            "crud_proxy_kops and single_temp_proxy_kops measure lock-free in-memory proxies omitting 2D spatial indexing and WAL persistence.",
        ),
    };
    std::fs::write(&args.out, serde_json::to_string_pretty(&report).unwrap())?;
    println!("Exp 3 Concurrency saved to {}", args.out.display());
    Ok(())
}
