//! Template clusters (hot-path.md section 2.2b, revision 7): samples of every
//! series a table maps to one cluster are processed, and their records keyed,
//! as the cluster's representative, the smallest series id of the cluster.

use std::collections::BTreeMap;

use plausibility_core::flags::*;
use plausibility_core::*;

const MS: i64 = 1_000_000;
const S: i64 = 1_000 * MS;

fn quiet(budget: u32) -> SeriesConfig {
    SeriesConfig {
        budget,
        expected_interval_ns: 1_000 * S,
        warmup: 1_000,
        ..SeriesConfig::default()
    }
}

fn table(version: u16, budget: u32, clusters: &[(u64, u32)]) -> Arc<ThresholdTable> {
    let mut b = ThresholdTable::builder(version).default_config(quiet(budget));
    for &(s, c) in clusters {
        b = b.cluster(s, c);
    }
    Arc::new(b.build().unwrap())
}

fn obs(f: &mut Filter, series: u64, t: i64, value: f64) -> Vec<Record> {
    let mut out = Vec::new();
    f.observe(&Sample::new(series, t, t, 0, value), &mut out);
    out
}

/// `1 + suppressed` per series over the records.
fn accounting(out: &[Record]) -> BTreeMap<u64, u64> {
    let mut m = BTreeMap::new();
    for r in out {
        *m.entry(r.series()).or_insert(0) += r.accounts_for();
    }
    m
}

#[test]
fn rep_is_smallest_member_and_identity_otherwise() {
    let t = table(
        1,
        100,
        &[(50, 7), (9, 7), (30, 7), (4, 8), (11, 9), (10, 9)],
    );
    assert_eq!(t.rep(50), 9);
    assert_eq!(t.rep(30), 9);
    assert_eq!(t.rep(9), 9);
    assert_eq!(t.rep(4), 4, "a cluster of one is its own representative");
    assert_eq!(t.rep(11), 10);
    assert_eq!(t.rep(12), 12, "unmapped");
    // A later mapping of the same series replaces the earlier one.
    let t = ThresholdTable::builder(1)
        .cluster(5, 1)
        .cluster(6, 1)
        .cluster(5, 2)
        .build()
        .unwrap();
    assert_eq!((t.rep(5), t.rep(6)), (5, 6));
    let t = ThresholdTable::builder(1).build().unwrap();
    assert_eq!(t.rep(u64::MAX), u64::MAX);
}

/// A flood of near-duplicate log series is one series: one window count, one
/// ladder, one accounting.
#[test]
fn members_collapse_into_one_series_accounting_and_ladder() {
    let mut f = Filter::new(table(1, 4, &[(21, 3), (22, 3), (23, 3)]));
    let mut out = Vec::new();
    for k in 0..12i64 {
        let series = 21 + (k % 3) as u64;
        out.extend(obs(&mut f, series, 10 * MS + k * MS, 1.0));
    }
    f.flush(&mut out);
    assert!(out.iter().all(|r| r.series() == 21), "{out:?}");
    assert_eq!(accounting(&out), BTreeMap::from([(21, 12)]));
    assert_eq!(f.stats().series_count, 1);
    // Budget 4: the first four pass, the fifth escalates the representative to
    // dedup and all further samples (identical values) fold into one run.
    assert_eq!(out.len(), 5, "{out:?}");
    let Record::Sample { sample, verdict } = out[3] else {
        panic!("{out:?}")
    };
    assert_eq!((sample.series, sample.event_ns), (21, 13 * MS));
    assert_eq!(verdict.action, Action::Pass);
    let Record::Run(r) = out[4] else {
        panic!("{out:?}")
    };
    assert_eq!((r.count, r.first_ns), (8, 14 * MS));
    assert_ne!(r.verdict.flags & TOO_RAPID, 0);

    // The same stream without clusters: three series, none over budget.
    let mut g = Filter::new(table(1, 4, &[]));
    let mut out = Vec::new();
    for k in 0..12i64 {
        let series = 21 + (k % 3) as u64;
        out.extend(obs(&mut g, series, 10 * MS + k * MS, 1.0));
    }
    assert_eq!(accounting(&out).len(), 3);
    assert!(out.iter().all(|r| r.verdict().flags & TOO_RAPID == 0));
}

/// State a series held before it joined a cluster is retired, exactly as
/// `retire`, on its first sample afterwards: pending run flushed, no Missing.
#[test]
fn lazy_retire_of_pre_cluster_state() {
    let mut f = Filter::new(table(1, 1, &[]));
    let mut out = obs(&mut f, 8, 0, 5.0);
    out.extend(obs(&mut f, 8, MS, 5.0)); // over budget: dedup run pending
    assert_eq!(out.len(), 1);
    f.publish(table(2, 1, &[(3, 1), (8, 1)])).unwrap();
    let got = obs(&mut f, 8, 2 * MS, 5.0);
    assert_eq!(got.len(), 2, "{got:?}");
    let Record::Run(r) = got[0] else {
        panic!("{got:?}")
    };
    assert_eq!((r.series, r.count, r.first_ns), (8, 1, MS));
    let Record::Sample { sample, verdict } = got[1] else {
        panic!("{got:?}")
    };
    assert_eq!((sample.series, sample.event_ns), (3, 2 * MS));
    assert_eq!((verdict.action, verdict.flags), (Action::Pass, 0));
    assert_eq!(verdict.threshold_version, 2);
    assert_eq!(f.stats().series_count, 1, "8's state was freed");
    out.extend(got);
    // Nothing is left for 8: a much later tick fires Missing only for 3.
    f.tick(10_000 * S, &mut out);
    let missing: Vec<u64> = out
        .iter()
        .filter_map(|r| match r {
            Record::Missing(m) => Some(m.series),
            _ => None,
        })
        .collect();
    assert_eq!(missing, vec![3]);
    f.flush(&mut out);
    assert_eq!(accounting(&out), BTreeMap::from([(3, 1), (8, 2)]));
}

/// When a smaller id joins the cluster it becomes the representative; the
/// former representative's state is retired on its next sample, and members
/// that never held state are simply re-keyed.
#[test]
fn representative_change_when_smaller_id_joins() {
    let mut f = Filter::new(table(1, 1, &[(5, 7), (9, 7)]));
    let mut out = obs(&mut f, 9, 0, 1.0); // keyed 5
    out.extend(obs(&mut f, 5, MS, 1.0)); // 5 over budget: run pending
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].series(), 5);
    f.publish(table(2, 1, &[(5, 7), (9, 7), (2, 7)])).unwrap();
    let got = obs(&mut f, 9, 2 * MS, 1.0);
    // 9 holds no state of its own: no retire; keyed 2, a new series.
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].series(), 2);
    out.extend(got);
    let got = obs(&mut f, 5, 3 * MS, 1.0);
    // 5's run is emitted, then the sample counts for 2 (over budget: run).
    assert_eq!(got.len(), 1, "{got:?}");
    let Record::Run(r) = got[0] else {
        panic!("{got:?}")
    };
    assert_eq!((r.series, r.count), (5, 1));
    out.extend(got);
    f.flush(&mut out);
    assert_eq!(accounting(&out), BTreeMap::from([(2, 2), (5, 2)]));
    assert_eq!(f.stats().series_count, 1);
}

/// A table with no clusters, or with clusters that never merge two observed
/// series, gives exactly the output of revision 6.
#[test]
fn no_clusters_is_unchanged() {
    let run = |t: Arc<ThresholdTable>| {
        let mut f = Filter::new(t);
        let mut out = Vec::new();
        let mut x = 0x1234_5678_9abc_def1u64;
        for k in 0..20_000i64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let series = x % 40;
            let value = ((x >> 20) % 4) as f64;
            f.observe(
                &Sample::new(series, k * 50_000, k * 50_000, 0, value),
                &mut out,
            );
            if k % 997 == 0 {
                f.retire(x % 41, &mut out);
            }
        }
        f.flush(&mut out);
        out
    };
    let plain = run(table(1, 3, &[]));
    // Singleton clusters and clusters of series never observed.
    let singles: Vec<(u64, u32)> = (0..40)
        .map(|s| (s, s as u32 + 100))
        .chain([(1_000, 1), (1_001, 1)])
        .collect();
    assert_eq!(plain, run(table(1, 3, &singles)));
    assert!(plain.len() > 1_000);
}

/// Cold-path bits come from the representative's own entry.
#[test]
fn cold_bits_and_config_follow_the_representative() {
    let t = ThresholdTable::builder(1)
        .default_config(quiet(100))
        .series_entry(
            4,
            SeriesEntry {
                config: SeriesConfig {
                    max: 10.0,
                    ..quiet(100)
                },
                cold_flags: ZEROED,
                cold_valid_until_ns: i64::MAX,
            },
        )
        .cluster(4, 1)
        .cluster(6, 1)
        .build()
        .unwrap();
    let mut f = Filter::new(Arc::new(t));
    let out = obs(&mut f, 6, 0, 20.0);
    let Record::Sample { sample, verdict } = out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(sample.series, 4);
    assert_eq!(verdict.flags, ZEROED | OVERFLOW);
}
