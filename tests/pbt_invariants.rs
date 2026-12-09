use bi_srtree::index::compaction::coalesce_rectangles;
use bi_srtree::model::{ConflictKey, EdgeVersion, TimePoint, ValueId, T_MAX};
use bi_srtree::tx::wal::{WalManager, WalPayload};
use bi_srtree::{bitemporal_update, BiSRTreeEngine};
use proptest::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::fs::OpenOptions;
use std::io::Write;

/// Slow, unindexed reference oracle M_ref storing the exact chronological sequence of updates.
#[derive(Default, Clone)]
struct ReferenceOracle {
    ops: Vec<(ConflictKey, ValueId, TimePoint, TimePoint, TimePoint)>,
}

impl ReferenceOracle {
    fn record(&mut self, key: ConflictKey, val: ValueId, v_s: TimePoint, v_e: TimePoint, x_s: TimePoint) {
        self.ops.push((key, val, v_s, v_e, x_s));
    }

    fn query(&self, key: ConflictKey, t_v: TimePoint, t_x: TimePoint) -> Option<ValueId> {
        let mut best: Option<(TimePoint, ValueId)> = None;
        for &(k, val, vs, ve, xs) in &self.ops {
            if k == key && xs <= t_x && vs <= t_v && t_v < ve {
                if best.map_or(true, |(bx, _)| xs > bx) {
                    best = Some((xs, val));
                }
            }
        }
        best.map(|(_, v)| v)
    }
}

/// P1: Global 2D Rectangle Disjointness across all records of a key.
fn assert_p1_disjoint(records: &[EdgeVersion]) {
    for (i, a) in records.iter().enumerate() {
        assert!(a.v_s < a.v_e, "Invalid valid-time on {:?}", a);
        assert!(a.x_s < a.x_e, "Invalid tx-time on {:?}", a);
        for b in &records[i + 1..] {
            assert!(
                !a.rect().overlaps_rect(&b.rect()),
                "P1 Violation: overlapping rectangles {:?} and {:?}",
                a.rect(),
                b.rect()
            );
        }
    }
}

/// P2: Boundary-Exhaustive Oracle Equivalence over B_v x B_x.
fn assert_p2_oracle(
    engine: &BiSRTreeEngine,
    oracle: &ReferenceOracle,
    key: ConflictKey,
    records: &[EdgeVersion],
) {
    let mut bv = BTreeSet::new();
    let mut bx = BTreeSet::new();
    for r in records {
        for b in [r.v_s, r.v_e] {
            if b > i64::MIN / 4 && b < T_MAX / 2 {
                bv.insert(b - 1);
                bv.insert(b);
                bv.insert(b + 1);
            }
        }
        for b in [r.x_s, r.x_e] {
            if b > i64::MIN / 4 && b < T_MAX / 2 {
                bx.insert(b - 1);
                bx.insert(b);
                bx.insert(b + 1);
            }
        }
    }
    for &tv in &bv {
        for &tx in &bx {
            let got = engine.lookup_as_of(&key, tv, tx).unwrap().map(|e| e.value);
            let exp = oracle.query(key, tv, tx);
            assert_eq!(
                got, exp,
                "P2 Oracle mismatch at key={} (tv={}, tx={}): got={:?}, exp={:?}",
                key, tv, tx, got, exp
            );
        }
    }
}

#[cfg(feature = "pbt-full")]
const PBT_CASES: u32 = 512;
#[cfg(not(feature = "pbt-full"))]
const PBT_CASES: u32 = 64;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PBT_CASES))]
    #[test]
    fn prop_p1_p2_p3_p4_splicing_and_coalescing(
        ops in prop::collection::vec((0u64..3, 1u64..5, 0i64..40, 1i64..20, prop::bool::ANY), 1..40)
    ) {
        let dir = std::env::temp_dir().join(format!("pbt_test_{}", rand::random::<u64>()));
        let engine = BiSRTreeEngine::open(&dir, 64, true, true, false).unwrap();
        let mut oracle = ReferenceOracle::default();
        let mut phys = 10u64;

        for (u, val, vs, dur, open_end) in ops {
            phys += 1;
            let key = ConflictKey::new(u, 1);
            let ve = if open_end { T_MAX } else { vs + dur };

            let before_count = engine.collect_all_records_for_key(&key).unwrap().len();
            let active_before = engine.tier1.get_active_for_key(&key);
            let covered_by_same = active_before.iter().any(|e| e.value == val && e.v_s <= vs && ve <= e.v_e);

            let (x_star, outcome) = engine.update(key, val, vs, ve, phys).unwrap();
            oracle.record(key, val, vs, ve, x_star);

            // P3: Case D Non-Bloat
            if covered_by_same {
                let after_count = engine.collect_all_records_for_key(&key).unwrap().len();
                prop_assert_eq!(before_count, after_count, "P3 violated: Case D created physical versions");
                prop_assert!(outcome.inserted.is_empty());
                prop_assert!(outcome.closed.is_empty());
            }

            let recs = engine.collect_all_records_for_key(&key).unwrap();
            assert_p1_disjoint(&recs);
            assert_p2_oracle(&engine, &oracle, key, &recs);
        }

        // P4: Coalescing Equivalence
        for u in 0u64..3 {
            let key = ConflictKey::new(u, 1);
            engine.compact_key(key).unwrap();
            let recs = engine.collect_all_records_for_key(&key).unwrap();
            assert_p1_disjoint(&recs);
            assert_p2_oracle(&engine, &oracle, key, &recs);

            // Also verify coalesce_rectangles directly preserves disjointness
            let coalesced = coalesce_rectangles(recs);
            assert_p1_disjoint(&coalesced);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn test_p5_fail_closed_lineage_invalidation() {
    let dir = std::env::temp_dir().join(format!("pbt_lineage_{}", rand::random::<u64>()));
    let engine = BiSRTreeEngine::open(&dir, 64, true, false, false).unwrap();
    let k1 = ConflictKey::new(1, 1);
    let k2 = ConflictKey::new(2, 1);

    engine.update(k1, 100, 0, T_MAX, 1).unwrap();
    engine.update(k2, 200, 0, T_MAX, 2).unwrap();

    engine.lineage.register_artifact(10, &[k1], vec![]);
    engine.lineage.register_artifact(20, &[k2], vec![10]);
    assert!(engine.lineage.valid_current(10));
    assert!(engine.lineage.valid_current(20));

    // Mutate k1 -> both artifact 10 and downstream artifact 20 must fail closed immediately
    engine.update(k1, 101, 5, T_MAX, 3).unwrap();
    assert!(!engine.lineage.valid_current(10), "P5 violated on direct artifact");
    assert!(!engine.lineage.valid_current(20), "P5 violated on cascading DAG artifact");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_wal_torn_tail_recovery_preserves_p1() {
    let dir = std::env::temp_dir().join(format!("pbt_wal_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let wal_path = dir.join("engine.wal");

    {
        let engine = BiSRTreeEngine::open(&dir, 64, true, true, true).unwrap();
        let k = ConflictKey::new(42, 7);
        engine.update(k, 1, 0, T_MAX, 10).unwrap();
        engine.update(k, 2, 10, T_MAX, 20).unwrap();
        engine.update(k, 3, 5, 12, 30).unwrap(); // Case C retroactive splice
    }

    // Append torn/corrupted bytes at the tail of WAL to simulate SIGKILL mid-write
    {
        let mut f = OpenOptions::new().append(true).open(&wal_path).unwrap();
        f.write_all(&[0xAA, 0xBB, 0xCC, 0x00, 0x11, 0x22, 0x33]).unwrap();
    }

    let mut recovered: HashMap<ConflictKey, Vec<EdgeVersion>> = HashMap::new();
    let stats = WalManager::recover_state(&wal_path, &mut recovered).unwrap();
    assert_eq!(stats.truncated_bytes, 7);
    assert_eq!(stats.committed_txs, 3);

    let recs = recovered.get(&ConflictKey::new(42, 7)).unwrap();
    assert_p1_disjoint(recs);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_decompose_disjoint_edge_cases() {
    let active = vec![
        EdgeVersion {
            id: 1,
            key: ConflictKey::new(1, 1),
            value: 10,
            v_s: 10,
            v_e: 20,
            x_s: 1,
            x_e: T_MAX,
            t_ver: 1,
            tx_id: 1,
        },
        EdgeVersion {
            id: 2,
            key: ConflictKey::new(1, 1),
            value: 99,
            v_s: 20,
            v_e: 30,
            x_s: 1,
            x_e: T_MAX,
            t_ver: 1,
            tx_id: 1,
        },
        EdgeVersion {
            id: 3,
            key: ConflictKey::new(1, 1),
            value: 10,
            v_s: 30,
            v_e: 40,
            x_s: 1,
            x_e: T_MAX,
            t_ver: 1,
            tx_id: 1,
        },
    ];
    let out = bitemporal_update(&active, ConflictKey::new(1, 1), 10, 5, 45, 2, 2, true);
    assert_eq!(out.closed.len(), 1);
    assert_eq!(out.watermark_updated.len(), 2);
    // Uncovered should be [5,10), [20,30), [40,45)
    assert_eq!(out.inserted.len(), 3);
}
