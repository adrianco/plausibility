//! Property tests for hot-path.md section 10.

use std::collections::HashMap;

use plausibility_core::flags::*;
use plausibility_core::*;
use proptest::prelude::*;

const MS: i64 = 1_000_000;

#[derive(Clone, Debug)]
enum Ev {
    Sample {
        series: u64,
        event_back: i64,
        adv: i64,
        seq: u64,
        value: f64,
        start_ns: i64,
        class: u32,
    },
    Retire(u64),
    Tick(i64),
    /// `n` samples of one series in quick succession (1 ms apart), values cycling.
    Burst {
        series: u64,
        n: u32,
        period: u8,
        nan_at: u32,
    },
    Publish(u8),
    Flush,
}

fn value() -> impl Strategy<Value = f64> {
    prop_oneof![
        4 => (0u8..4).prop_map(|k| k as f64), // repeats, for dedup
        2 => -5.0f64..105.0,
        1 => Just(f64::NAN),
        1 => Just(f64::INFINITY),
        1 => Just(f64::NEG_INFINITY),
        1 => Just(-0.0),
        1 => (0u64..2048).prop_map(|e| f64::from_bits(e << 52 | 0x5a5a5)), // spread sketch bins
    ]
}

fn ev() -> impl Strategy<Value = Ev> {
    prop_oneof![
        20 => (0u64..6, -2i64..40, 0i64..30, 0u64..8, value(), prop_oneof![3 => Just(0i64), 1 => 1i64..4], 0u32..3).prop_map(
            |(series, eb, adv, seq, value, start_ns, class)| Ev::Sample {
                series,
                event_back: eb * 10 * MS,
                // mostly small steps, sometimes a decreasing arrival (negative)
                adv: (adv - 2) * 20 * MS,
                seq,
                value,
                start_ns,
                class,
            }
        ),
        1 => (0u64..6).prop_map(Ev::Retire),
        2 => (0i64..400).prop_map(|a| Ev::Tick(a * 10 * MS)),
        1 => (0u64..6, 1u32..80, 1u8..4, 0u32..100).prop_map(|(series, n, period, nan_at)| Ev::Burst { series, n, period, nan_at }),
        1 => (0u8..4).prop_map(Ev::Publish),
        1 => Just(Ev::Flush),
    ]
}

fn config(k: u8) -> SeriesConfig {
    let k = k as i64;
    SeriesConfig {
        kind: match k % 3 {
            0 => Kind::Gauge,
            1 => Kind::Counter,
            _ => Kind::Delta,
        },
        min: if k % 2 == 0 { 0.0 } else { f64::NEG_INFINITY },
        max: 100.0,
        max_step: 30.0,
        expected_interval_ns: (50 + 40 * k) * MS,
        stale_factor: 3,
        infrequent_factor: 2,
        lag_floor_ns: 50 * MS,
        lag_factor: 2,
        future_tolerance_ns: 20 * MS,
        budget: 1 + (k as u32 % 3),
        window_ns: (100 + 100 * k) * MS,
        sample_keep: 1 + (k as u32 % 4),
        warmup: (k as u32) % 3,
    }
}

fn table(version: u16, k: u8, max_series: usize) -> Arc<ThresholdTable> {
    let mut b = ThresholdTable::builder(version)
        .default_config(config(k))
        .max_series(max_series)
        .global_budget(if k.is_multiple_of(2) { 6 } else { u32::MAX })
        .cold_enabled(k % 2 == 1)
        .series(1, config(k + 1))
        .class(1, config(k + 3));
    b = b.series_entry(
        2,
        SeriesEntry {
            config: config(k + 2),
            cold_flags: ZEROED | DEGRADATION,
            cold_valid_until_ns: (k as i64) * 300 * MS,
        },
    );
    Arc::new(b.build().unwrap())
}

/// A recording sink that checks the no-hidden-hazards and summary-exactness
/// properties on the fly using the per-sample trace.
#[derive(Default)]
struct Checker {
    out: Vec<Record>,
    /// Per series: OR of hazard bits, count, values of samples added to the pending record.
    pending: HashMap<u64, (u16, u64, Vec<f64>)>,
    /// Per series: OR of hazard bits of samples held at the sample rung.
    held: HashMap<u64, u16>,
    last_emitted_trace: Option<Trace>,
}

impl Sink for Checker {
    fn emit(&mut self, r: &Record) {
        let f = r.verdict().flags;
        assert_eq!(f & !DEFINED, 0, "reserved bits set");
        assert_eq!(r.verdict().confidence, confidence(f));
        match r {
            Record::Sample { sample, verdict } => {
                let t = self
                    .last_emitted_trace
                    .take()
                    .expect("trace precedes its Sample record");
                assert_eq!(t.series, sample.series);
                assert_eq!(
                    verdict.flags & t.flags,
                    t.flags,
                    "no hidden hazards (own sample)"
                );
                if verdict.suppressed > 0 {
                    assert_eq!(verdict.action, Action::Sample);
                    let h = self.held.remove(&sample.series).unwrap_or(0);
                    assert_eq!(
                        verdict.flags & h,
                        h,
                        "no hidden hazards (held, kept sample)"
                    );
                }
            }
            Record::Run(run) if run.verdict.action == Action::Sample => {
                let h = self
                    .held
                    .remove(&run.series)
                    .expect("held run has held samples");
                assert_eq!(run.verdict.flags & h, h, "no hidden hazards (held run)");
                assert_eq!(run.verdict.rung, Rung::Sample);
                assert_eq!(run.verdict.suppressed as u64, run.count - 1);
                assert_ne!(run.verdict.flags & SUMMARISED, 0);
            }
            Record::Run(run) => {
                let (bits, n, _) = self
                    .pending
                    .remove(&run.series)
                    .expect("run has pending samples");
                assert_eq!(run.count, n);
                assert_eq!(run.verdict.flags & bits, bits, "no hidden hazards (run)");
                assert_ne!(run.verdict.flags & SUMMARISED, 0);
                assert_eq!(run.verdict.suppressed as u64, n - 1);
                assert_eq!(run.verdict.rung, Rung::Dedup, "runs carry their build rung");
            }
            Record::Summary(s) => {
                let (bits, n, vals) = self
                    .pending
                    .remove(&s.series)
                    .expect("summary has pending samples");
                assert_eq!(s.verdict.flags & bits, bits, "no hidden hazards (summary)");
                assert_ne!(s.verdict.flags & SUMMARISED, 0);
                assert_eq!(
                    s.verdict.rung,
                    Rung::Summarise,
                    "summaries carry their build rung"
                );
                // Summary exactness.
                assert_eq!(s.count, n);
                let sum = vals
                    .iter()
                    .filter(|v| !v.is_nan())
                    .fold(0.0f64, |a, &v| a + v);
                assert_eq!(s.sum.to_bits(), sum.to_bits(), "sum is the left fold");
                assert_eq!(s.sketch.total(), n);
                let last = *vals.last().unwrap();
                assert_eq!(s.last.to_bits(), last.to_bits());
            }
            Record::Missing(m) => {
                assert_eq!(m.verdict.flags & MISSING, MISSING);
                assert_eq!(m.verdict.suppressed, 0);
            }
        }
        self.out.push(*r);
    }
    fn trace(&mut self, t: &Trace) {
        assert!(self.last_emitted_trace.is_none());
        match t.disposition {
            Disposition::Emitted => self.last_emitted_trace = Some(*t),
            Disposition::Pending => {
                let e = self.pending.entry(t.series).or_default();
                e.0 |= t.flags & HAZARDS;
                e.1 += 1;
                e.2.push(t.value);
            }
            Disposition::Held => *self.held.entry(t.series).or_default() |= t.flags & HAZARDS,
        }
    }
}

struct Run {
    records: Vec<Record>,
    received: HashMap<u64, u64>,
}

/// Shadow staleness model: per series (deadline, reported) from the last sample.
fn drive(evs: &[Ev], max_series: usize, capacity: usize, k0: u8) -> Run {
    let mut f = Filter::with_capacity(table(1, k0, max_series), capacity);
    let mut ck = Checker::default();
    let mut now = i64::MIN;
    let mut clock = 0i64; // the stream's arrival clock (can be fed decreasing values)
    let mut received: HashMap<u64, u64> = HashMap::new();
    let mut version = 1u16;
    let mut k = k0;
    let mut shadow: HashMap<u64, (i64, bool)> = HashMap::new();
    let mut known: Vec<u64> = Vec::new();

    let expect_missing = |now: i64, shadow: &mut HashMap<u64, (i64, bool)>| -> Vec<(i64, u64)> {
        let mut v: Vec<(i64, u64)> = shadow
            .iter()
            .filter(|(_, (d, r))| *d <= now && !*r)
            .map(|(s, (d, _))| (*d, *s))
            .collect();
        v.sort();
        for (_, s) in &v {
            shadow.get_mut(s).unwrap().1 = true;
        }
        v
    };
    let missing_in = |recs: &[Record]| -> Vec<(i64, u64)> {
        recs.iter()
            .filter_map(|r| match r {
                Record::Missing(m) => Some((m.deadline_ns, m.series)),
                _ => None,
            })
            .collect()
    };

    for e in evs {
        let start = ck.out.len();
        match *e {
            Ev::Sample {
                series,
                event_back,
                adv,
                seq,
                value,
                start_ns,
                class,
            } => {
                clock += adv;
                let arrival = clock;
                *received.entry(series).or_default() += 1;
                f.observe(
                    &Sample {
                        start_ns,
                        class,
                        ..Sample::new(series, arrival - event_back, arrival, seq, value)
                    },
                    &mut ck,
                );
                now = now.max(arrival);
                let exp = expect_missing(now, &mut shadow);
                assert_eq!(missing_in(&ck.out[start..]), exp, "staleness order");
                if known.contains(&series) || known.len() < max_series.min(capacity) {
                    if !known.contains(&series) {
                        known.push(series);
                    }
                    let c = *f.table().resolve(series, class);
                    let d = now.saturating_add(
                        c.expected_interval_ns.saturating_mul(c.stale_factor as i64),
                    );
                    shadow.insert(series, (d, false));
                } else {
                    let r = ck.out.last().unwrap().verdict();
                    assert_eq!(r.flags, UNCHECKED);
                }
            }
            Ev::Burst {
                series,
                n,
                period,
                nan_at,
            } => {
                for j in 0..n {
                    clock += MS;
                    let arrival = clock;
                    let value = if j == nan_at {
                        f64::NAN
                    } else {
                        (j % period as u32) as f64
                    };
                    *received.entry(series).or_default() += 1;
                    let start = ck.out.len();
                    f.observe(&Sample::new(series, arrival, arrival, 0, value), &mut ck);
                    now = now.max(arrival);
                    let exp = expect_missing(now, &mut shadow);
                    assert_eq!(missing_in(&ck.out[start..]), exp, "staleness order (burst)");
                    if known.contains(&series) || known.len() < max_series.min(capacity) {
                        if !known.contains(&series) {
                            known.push(series);
                        }
                        let c = *f.table().resolve(series, 0);
                        shadow.insert(
                            series,
                            (
                                now.saturating_add(
                                    c.expected_interval_ns.saturating_mul(c.stale_factor as i64),
                                ),
                                false,
                            ),
                        );
                    }
                }
            }
            Ev::Tick(a) => {
                now = now.saturating_add(a);
                f.tick(now, &mut ck);
                let exp = expect_missing(now, &mut shadow);
                assert_eq!(missing_in(&ck.out[start..]), exp, "staleness order (tick)");
            }
            Ev::Publish(d) => {
                version += 1;
                k = (k + d) % 4;
                f.publish(table(version, k, max_series)).unwrap();
            }
            Ev::Retire(series) => {
                f.retire(series, &mut ck);
                assert!(
                    missing_in(&ck.out[start..]).is_empty(),
                    "retire emits no Missing"
                );
                shadow.remove(&series);
                known.retain(|&x| x != series);
            }
            Ev::Flush => {
                f.flush(&mut ck);
                assert!(missing_in(&ck.out[start..]).is_empty());
            }
        }
    }
    f.flush(&mut ck);
    assert!(ck.pending.is_empty(), "everything flushed");
    Run {
        records: ck.out,
        received,
    }
}

fn fmt(r: &[Record]) -> Vec<String> {
    r.iter().map(|x| format!("{x:?}")).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, ..ProptestConfig::default() })]

    /// Accounting (10.1) and fail-open (10.2), plus everything `Checker` asserts:
    /// no hidden hazards in runs and summaries (10.5), summary exactness (10.6),
    /// staleness ordering against a scan-based shadow model.
    #[test]
    fn accounting_and_invariants(evs in prop::collection::vec(ev(), 0..300), max_series in 1usize..8, k in 0u8..4) {
        let run = drive(&evs, max_series, max_series, k);
        let mut acc: HashMap<u64, u64> = HashMap::new();
        for r in &run.records {
            *acc.entry(r.series()).or_default() += r.accounts_for();
        }
        acc.retain(|_, v| *v > 0);
        prop_assert_eq!(acc, run.received);
    }

    /// Determinism (10.3): same input and tables give the same output,
    /// independent of the series-table capacity (slot layout).
    #[test]
    fn determinism(evs in prop::collection::vec(ev(), 0..200), max_series in 1usize..8, k in 0u8..4) {
        let a = drive(&evs, max_series, max_series, k);
        let b = drive(&evs, max_series, max_series, k);
        let c = drive(&evs, max_series, 1000, k);
        prop_assert_eq!(fmt(&a.records), fmt(&b.records));
        prop_assert_eq!(fmt(&a.records), fmt(&c.records));
    }
}

/// Revision 3: hazards of samples dropped at the sample rung are carried by
/// the next kept sample (`held_flags`), so property 10.5 holds.
#[test]
fn sample_rung_carries_held_hazards() {
    let c = SeriesConfig {
        budget: 1,
        sample_keep: 2,
        window_ns: 1_000_000 * MS,
        expected_interval_ns: 1_000_000 * MS,
        ..SeriesConfig::default()
    };
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(c)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let mut ck = Checker::default();
    // 1 pass, 2..=4 dedup, 5..=16 summarise, 17.. sample: counter 1 kept, 2 held (NaN), 3 kept
    for k in 0..19i64 {
        let v = if k == 17 { f64::NAN } else { 1.0 };
        f.observe(&Sample::new(1, k, k, 0, v), &mut ck);
    }
    let last = ck.out.last().unwrap().verdict();
    assert_eq!((last.action, last.suppressed), (Action::Sample, 1));
    assert_ne!(last.flags & CORRUPT, 0);
}

/// The generator reaches every action, rung and hazard bit (guards against a
/// vacuous property run).
#[test]
fn generator_coverage() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut actions = std::collections::BTreeSet::new();
    let mut rungs = std::collections::BTreeSet::new();
    let mut bits = 0u16;
    for _ in 0..300 {
        let evs = prop::collection::vec(ev(), 100..300)
            .new_tree(&mut runner)
            .unwrap()
            .current();
        let run = drive(&evs, 4, 4, 0);
        for r in &run.records {
            actions.insert(r.verdict().action);
            rungs.insert(r.verdict().rung);
            bits |= r.verdict().flags;
        }
    }
    assert_eq!(actions.len(), 6, "{actions:?}");
    assert_eq!(rungs.len(), 4, "{rungs:?}");
    assert_eq!(bits, DEFINED & !COORDINATION, "bits {bits:#x}");
}
