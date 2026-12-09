use clap::Parser;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "chrono-gen", about = "ChronoSynthetics bi-temporal workload generator")]
struct Args {
    #[arg(long, default_value_t = 10_000_000)]
    events: usize,
    #[arg(long, default_value_t = 100_000)]
    keys: u64,
    #[arg(long, default_value_t = 0.20)]
    late: f64,
    #[arg(long, default_value_t = 0.60)]
    dup: f64,
    #[arg(long, default_value_t = 0.8)]
    zipf: f64,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value = "data/s10m.bin")]
    out: PathBuf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SynthEvent {
    pub u: u64,
    pub r: u32,
    pub value: u64,
    pub v_s: i64,
    pub v_e: i64,
    pub phys_now: u64,
}

fn sample_zipf(rng: &mut StdRng, n: u64, theta: f64, cdf: &[f64]) -> u64 {
    if theta <= 0.0 {
        return rng.gen_range(0..n);
    }
    let u: f64 = rng.gen();
    match cdf.binary_search_by(|p| p.partial_cmp(&u).unwrap()) {
        Ok(i) => i as u64,
        Err(i) => (i as u64).min(n - 1),
    }
}

fn main() -> std::io::Result<()> {
    let args = Args::parse();
    if let Some(p) = args.out.parent() {
        std::fs::create_dir_all(p)?;
    }

    let mut cdf = Vec::new();
    if args.zipf > 0.0 {
        let mut sum = 0.0f64;
        cdf.reserve(args.keys as usize);
        for i in 1..=args.keys {
            sum += 1.0 / (i as f64).powf(args.zipf);
            cdf.push(sum);
        }
        for v in &mut cdf {
            *v /= sum;
        }
    }

    let mut rng = StdRng::seed_from_u64(args.seed);
    let mut last_val = vec![1u64; args.keys as usize];
    let mut last_vs = vec![0i64; args.keys as usize];

    let file = File::create(&args.out)?;
    let mut w = BufWriter::with_capacity(1024 * 1024, file);
    w.write_all(&(args.events as u64).to_le_bytes())?;

    for i in 0..args.events {
        let u = sample_zipf(&mut rng, args.keys, args.zipf, &cdf);
        let idx = u as usize;
        let is_dup = rng.gen::<f64>() < args.dup;
        let is_late = !is_dup && rng.gen::<f64>() < args.late;

        let t_base = (i as i64) / 10 + 100;
        let (val, v_s, v_e) = if is_dup {
            (last_val[idx], last_vs[idx], bi_srtree::T_MAX)
        } else if is_late && last_vs[idx] > 10 {
            let new_val = last_val[idx] + 1;
            let retro_s = rng.gen_range(0..last_vs[idx]);
            let retro_e = (retro_s + rng.gen_range(1..20)).min(last_vs[idx] + 5);
            (new_val, retro_s, retro_e)
        } else {
            let new_val = last_val[idx] + 1;
            let vs = t_base.max(last_vs[idx] + 1);
            last_val[idx] = new_val;
            last_vs[idx] = vs;
            (new_val, vs, bi_srtree::T_MAX)
        };

        let ev = SynthEvent {
            u,
            r: 1,
            value: val,
            v_s,
            v_e,
            phys_now: (i as u64) + 1,
        };
        bincode::serialize_into(&mut w, &ev).expect("serialize SynthEvent");
    }
    w.flush()?;
    println!("Generated {} events to {}", args.events, args.out.display());
    Ok(())
}
