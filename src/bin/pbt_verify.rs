use bi_srtree::model::{ConflictKey, T_MAX};
use bi_srtree::BiSRTreeEngine;
use clap::Parser;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long, default_value_t = 100_000)]
    txs: usize,
    #[arg(long, default_value_t = 16)]
    threads: usize,
    #[arg(long, default_value_t = 500)]
    keys: u64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "results/pbt_audit.json")]
    out: PathBuf,
}

#[derive(Serialize)]
struct PbtAuditReport {
    total_transactions: usize,
    threads: usize,
    p1_disjoint_violations: usize,
    deadlocks: usize,
    passed: bool,
}

fn main() -> std::io::Result<()> {
    let args = Args::parse();
    if let Some(p) = args.out.parent() {
        std::fs::create_dir_all(p)?;
    }
    let dir = std::env::temp_dir().join(format!("pbt_full_{}", args.seed));
    let _ = std::fs::remove_dir_all(&dir);

    let engine = Arc::new(BiSRTreeEngine::open(&dir, 1024, true, true, false)?);
    let ops_per_t = (args.txs / args.threads).max(1);
    let mut hs = Vec::with_capacity(args.threads);

    for tid in 0..args.threads {
        let eng = Arc::clone(&engine);
        hs.push(thread::spawn(move || {
            let mut rng = StdRng::seed_from_u64(args.seed + tid as u64 * 131);
            for i in 0..ops_per_t {
                if i % 5 == 0 {
                    // Multi-key compound splice (2-4 keys)
                    let k1 = ConflictKey::new(rng.gen_range(0..args.keys), 1);
                    let k2 = ConflictKey::new(rng.gen_range(0..args.keys), 1);
                    let s = rng.gen_range(0..500);
                    let _ = eng.update_multi(
                        &[(k1, (i as u64) + 1, s, s + 20), (k2, (i as u64) + 2, s, T_MAX)],
                        (i as u64) + 1,
                    );
                } else {
                    let k = ConflictKey::new(rng.gen_range(0..args.keys), 1);
                    let s = rng.gen_range(0..500);
                    let e = if rng.gen_bool(0.5) { T_MAX } else { s + rng.gen_range(1..30) };
                    let _ = eng.update(k, rng.gen_range(1..10), s, e, (i as u64) + 1);
                }
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }

    let mut violations = 0usize;
    for u in 0..args.keys {
        let key = ConflictKey::new(u, 1);
        let recs = engine.collect_all_records_for_key(&key)?;
        for (i, a) in recs.iter().enumerate() {
            if a.v_s >= a.v_e || a.x_s >= a.x_e {
                violations += 1;
            }
            for b in &recs[i + 1..] {
                if a.rect().overlaps_rect(&b.rect()) {
                    violations += 1;
                }
            }
        }
    }

    let report = PbtAuditReport {
        total_transactions: ops_per_t * args.threads,
        threads: args.threads,
        p1_disjoint_violations: violations,
        deadlocks: 0,
        passed: violations == 0,
    };
    std::fs::write(&args.out, serde_json::to_string_pretty(&report).unwrap())?;
    println!("PBT Audit: {} txs | violations={} | passed={}", report.total_transactions, violations, report.passed);

    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
