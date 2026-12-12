//! Unit tests: each hot-path check, the ladder, flush, cap and cold expiry.

use plausibility_core::flags::*;
use plausibility_core::*;

const S: i64 = 1_000_000_000;
const MS: i64 = 1_000_000;

fn table(c: SeriesConfig) -> Arc<ThresholdTable> {
    Arc::new(
        ThresholdTable::builder(7)
            .default_config(c)
            .build()
            .unwrap(),
    )
}

fn smp(series: u64, event_ns: i64, arrival_ns: i64, seq: u64, value: f64) -> Sample {
    Sample::new(series, event_ns, arrival_ns, seq, value)
}

/// Observe one sample and return the records it produced.
fn obs(f: &mut Filter, s: Sample) -> Vec<Record> {
    let mut out = Vec::new();
    f.observe(&s, &mut out);
    out
}

/// Flags of the single Sample record produced by observing `s`.
fn flags_of(f: &mut Filter, s: Sample) -> u16 {
    let out = obs(f, s);
    let r: Vec<_> = out
        .iter()
        .filter(|r| matches!(r, Record::Sample { .. }))
        .collect();
    assert_eq!(r.len(), 1, "expected one Sample record, got {out:?}");
    r[0].verdict().flags
}

fn quiet() -> SeriesConfig {
    // Large intervals so timing checks stay silent unless a test wants them.
    SeriesConfig {
        expected_interval_ns: 1000 * S,
        ..SeriesConfig::default()
    }
}

#[test]
fn clean_sample_passes() {
    let mut f = Filter::new(table(quiet()));
    let out = obs(&mut f, smp(1, 0, 5 * MS, 1, 42.0));
    assert_eq!(out.len(), 1);
    let Record::Sample { sample, verdict } = out[0] else {
        panic!()
    };
    assert_eq!(sample.value, 42.0);
    assert_eq!(
        verdict,
        Verdict {
            confidence: 255,
            action: Action::Pass,
            flags: 0,
            suppressed: 0,
            lag_ms: 5,
            format_version: 1,
            rung: Rung::Pass,
            threshold_version: 7
        }
    );
}

#[test]
fn overflow_iff_condition() {
    let c = SeriesConfig {
        min: -10.0,
        max: 10.0,
        max_step: f64::INFINITY,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut t = 0;
    let mut next = |f: &mut Filter, series, v: f64| {
        t += S;
        flags_of(f, smp(series, t, t, 0, v)) & OVERFLOW != 0
    };
    assert!(!next(&mut f, 1, 10.0));
    assert!(next(&mut f, 1, 10.5));
    assert!(!next(&mut f, 1, f64::NAN));
    assert!(next(&mut f, 1, f64::INFINITY));
    assert!(next(&mut f, 1, f64::NEG_INFINITY));
    assert!(!next(&mut f, 1, -10.0));
    // Infinite bounds: infinity is not overflow.
    let mut g = Filter::new(table(quiet()));
    let mut t = 0;
    for v in [f64::INFINITY, f64::NEG_INFINITY, 1e308] {
        t += S;
        assert_eq!(flags_of(&mut g, smp(1, t, t, 0, v)) & OVERFLOW, 0);
    }
    // Counter: reset (decrease) and sign flip.
    let mut h = Filter::new(table(SeriesConfig {
        kind: Kind::Counter,
        ..quiet()
    }));
    let mut t = 0;
    let mut next = |v: f64| {
        t += S;
        flags_of(&mut h, smp(2, t, t, 0, v))
    };
    assert_eq!(next(5.0) & OVERFLOW, 0);
    assert_eq!(next(5.0) & OVERFLOW, 0);
    assert_ne!(next(4.0) & OVERFLOW, 0);
    assert_eq!(next(4.5) & OVERFLOW, 0);
    let neg = next(-1.0);
    assert_ne!(neg & OVERFLOW, 0);
    assert_eq!(
        neg & CORRUPT,
        0,
        "value < min is not corruption for counters"
    );
    // NaN does not update last_value, so the counter compares with 4.5 / -1.
    assert_ne!(next(f64::NAN) & CORRUPT, 0);
}

#[test]
fn corrupt_iff_condition() {
    let c = SeriesConfig {
        min: 0.0,
        max_step: 4.0,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut t = 0;
    let mut next = |f: &mut Filter, v: f64| {
        t += S;
        flags_of(f, smp(1, t, t, 0, v)) & CORRUPT != 0
    };
    assert!(!next(&mut f, 1.0)); // first value: no step check
    assert!(!next(&mut f, 5.0)); // step 4, not > 4
    assert!(next(&mut f, 9.5)); // step 4.5
    assert!(next(&mut f, f64::NAN));
    assert!(!next(&mut f, 9.0)); // last_value is still 9.5 (NaN not stored)
    assert!(next(&mut f, -0.5)); // below min (and a big step)
    assert!(!next(&mut f, f64::INFINITY)); // non-finite: no step check
    assert!(!next(&mut f, 1.0)); // last_value infinite: no step check

    // Delta series: no step check; below min is corrupt.
    let mut d = Filter::new(table(SeriesConfig {
        kind: Kind::Delta,
        min: 0.0,
        max_step: 1.0,
        ..quiet()
    }));
    assert_eq!(flags_of(&mut d, smp(1, S, S, 0, 1.0)) & CORRUPT, 0);
    assert_eq!(
        flags_of(&mut d, smp(1, 2 * S, 2 * S, 0, 100.0)) & CORRUPT,
        0
    );
    assert_ne!(flags_of(&mut d, smp(1, 3 * S, 3 * S, 0, -1.0)) & CORRUPT, 0);

    // Future timestamp: event > arrival + tolerance (1 s).
    let mut g = Filter::new(table(quiet()));
    assert_eq!(
        flags_of(&mut g, smp(1, 11 * S, 10 * S, 0, 1.0)) & CORRUPT,
        0
    );
    assert_ne!(
        flags_of(&mut g, smp(1, 21 * S + 1, 20 * S, 0, 1.0)) & CORRUPT,
        0
    );
}

#[test]
fn out_of_order_iff_condition() {
    let mut f = Filter::new(table(quiet()));
    let o = |f: &mut Filter, e, a, seq, v| flags_of(f, smp(1, e, a, seq, v)) & OUT_OF_ORDER != 0;
    assert!(!o(&mut f, 10, 100, 5, 1.0));
    assert!(o(&mut f, 11, 200, 5, 2.0)); // same seq
    assert!(o(&mut f, 12, 300, 4, 3.0)); // lower seq
    // OOO samples do not move last_event / last_seq.
    assert!(!o(&mut f, 13, 400, 6, 4.0));
    assert!(o(&mut f, 12, 500, 7, 5.0)); // earlier event
    assert!(!o(&mut f, 14, 600, 0, 6.0)); // seq absent
    assert!(!o(&mut f, 15, 700, 8, 7.0)); // last_seq = 6 (seq 7 was OOO)
    assert!(o(&mut f, 15, 800, 0, 7.0)); // exact duplicate: same event, same value bits
    assert!(!o(&mut f, 15, 900, 0, 7.5)); // same event, different value
    // Duplicate rule applies with sequence numbers too (Lean model, rev 4).
    assert!(!o(&mut f, 16, 1000, 9, 8.0));
    assert!(o(&mut f, 16, 1100, 10, 8.0));
}

#[test]
fn too_rapid_iff_over_budget() {
    let mut f = Filter::new(table(SeriesConfig {
        budget: 2,
        ..quiet()
    }));
    let mut out = Vec::new();
    for k in 0..4 {
        f.observe(&smp(1, k, k, 0, k as f64), &mut out);
    }
    // samples 1, 2 pass; 3, 4 go to the dedup rung (distinct values -> runs)
    f.flush(&mut out);
    let fl: Vec<u16> = out.iter().map(|r| r.verdict().flags & TOO_RAPID).collect();
    assert_eq!(fl[0], 0);
    assert_eq!(fl[1], 0);
    assert!(fl[2..].iter().all(|&x| x != 0), "{out:?}");

    // Global budget across series.
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(quiet())
            .global_budget(3)
            .build()
            .unwrap(),
    );
    let mut g = Filter::new(t);
    let r: Vec<u16> = (0..5)
        .map(|k| flags_of(&mut g, smp(k, 0, 0, 0, 1.0)) & TOO_RAPID)
        .collect();
    assert_eq!(r, vec![0, 0, 0, TOO_RAPID, TOO_RAPID]);
    // Next global window resets.
    assert_eq!(flags_of(&mut g, smp(9, S, S, 0, 1.0)) & TOO_RAPID, 0);
}

#[test]
fn infrequent_after_ewma_update() {
    // expected 1 s, factor 2, warmup 1.
    let c = SeriesConfig {
        expected_interval_ns: S,
        infrequent_factor: 2,
        warmup: 1,
        stale_factor: 1000,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let i = |f: &mut Filter, t: i64| flags_of(f, smp(1, t, t, 0, t as f64)) & INFREQUENT != 0;
    assert!(!i(&mut f, 0)); // pre-sample count 0 < warmup (6.5a)
    // ewma = 1s + (25s - 1s)/8 = 4s > 2s; pre-sample count 1 >= warmup
    assert!(i(&mut f, 25 * S));
    // ewma = 4s + (1s - 4s)/8 = 3.625s
    assert!(i(&mut f, 26 * S));
    let mut t = 26 * S;
    let mut last = true;
    for _ in 0..20 {
        t += S;
        last = i(&mut f, t);
    }
    assert!(!last);
}

#[test]
fn delayed_iff_lag_over_threshold() {
    let c = SeriesConfig {
        warmup: 2,
        lag_floor_ns: 2 * S,
        lag_factor: 4,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let d = |f: &mut Filter, e: i64, a: i64| flags_of(f, smp(1, e, a, 0, a as f64)) & DELAYED != 0;
    assert!(!d(&mut f, 0, 10 * S)); // warmup: count 0
    assert!(!d(&mut f, 10 * S, 20 * S)); // warmup: count 1
    // lag_ewma after 2 samples: 10/8 = 1.25s, then 1.25 + (10-1.25)/8 = 2.34375s
    // threshold max(2s, 4*2.34s = 9.375s); lag 9.5s > threshold
    assert!(d(&mut f, 20 * S + S / 2, 30 * S));
    // delayed sample did not move the baseline; 9.3s lag is under 9.375s
    assert!(!d(&mut f, 40 * S - 9_300 * MS, 40 * S));
    // Below floor never flagged.
    let mut g = Filter::new(table(c));
    for k in 0..10 {
        assert!(!d(&mut g, k * S, k * S + 2 * S));
    }
}

#[test]
fn lag_ms_clamped() {
    let mut f = Filter::new(table(quiet()));
    let out = obs(&mut f, smp(1, 10 * S, 5 * S, 0, 1.0)); // negative lag (and future)
    assert_eq!(out[0].verdict().lag_ms, 0);
    let out = obs(&mut f, smp(2, i64::MIN, i64::MAX, 0, 1.0));
    assert!(matches!(out[0], Record::Missing(_)), "series 1 fires first");
    assert_eq!(out[1].verdict().lag_ms, u32::MAX);
}

#[test]
fn missing_fires_in_deadline_series_order_and_marks_next_sample() {
    let c = SeriesConfig {
        expected_interval_ns: S,
        stale_factor: 3,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    f.observe(&smp(5, 0, 0, 0, 1.0), &mut out); // deadline 3s
    f.observe(&smp(3, 0, 0, 0, 1.0), &mut out); // deadline 3s
    f.observe(&smp(9, S / 2, S / 2, 0, 1.0), &mut out); // deadline 3.5s
    f.observe(&smp(5, S, S, 0, 2.0), &mut out); // 5 moves to 4s (lazily)
    out.clear();
    f.tick(3 * S - 1, &mut out);
    assert!(out.is_empty());
    f.tick(10 * S, &mut out);
    let got: Vec<(u64, i64)> = out
        .iter()
        .map(|r| match r {
            Record::Missing(m) => (m.series, m.deadline_ns),
            _ => panic!("{r:?}"),
        })
        .collect();
    assert_eq!(got, vec![(3, 3 * S), (9, 3 * S + S / 2), (5, 4 * S)]);
    let m = out[0].verdict();
    assert_eq!(
        (m.action, m.flags, m.confidence, m.suppressed),
        (Action::Missing, MISSING, 127, 0)
    );
    // Fires once.
    out.clear();
    f.tick(20 * S, &mut out);
    assert!(out.is_empty());
    // Next sample carries MISSING; the one after does not.
    assert_ne!(
        flags_of(&mut f, smp(3, 21 * S, 21 * S, 0, 1.0)) & MISSING,
        0
    );
    assert_eq!(
        flags_of(&mut f, smp(3, 22 * S, 22 * S, 0, 1.0)) & MISSING,
        0
    );
}

#[test]
fn missing_fires_before_sample_and_flushes_pending_first() {
    let c = SeriesConfig {
        expected_interval_ns: S,
        stale_factor: 2,
        budget: 1,
        window_ns: 10 * S,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    f.observe(&smp(1, 0, 0, 0, 1.0), &mut out); // pass
    f.observe(&smp(1, 1, 1, 0, 1.0), &mut out); // count 2 > budget -> dedup run
    assert_eq!(out.len(), 1);
    out.clear();
    // Arrival at 5s: deadline 2s+1 has passed; Run then Missing then the sample.
    f.observe(&smp(1, 5 * S, 5 * S, 0, 1.0), &mut out);
    assert!(
        matches!(out[0], Record::Run(RunRecord { count: 1, .. })),
        "{out:?}"
    );
    assert!(matches!(out[1], Record::Missing(_)));
    // Sample at 5s is in the same 10s window, count 3 > budget: still dedup -> pending
    assert_eq!(out.len(), 2);
    f.flush(&mut out);
    assert_ne!(out[2].verdict().flags & MISSING, 0);
}

#[test]
fn deadline_moving_earlier_after_table_swap() {
    let mut f = Filter::new(table(SeriesConfig {
        expected_interval_ns: 100 * S,
        ..SeriesConfig::default()
    }));
    let mut out = Vec::new();
    f.observe(&smp(1, 0, 0, 0, 1.0), &mut out); // deadline 300s
    f.publish(Arc::new(
        ThresholdTable::builder(8)
            .default_config(SeriesConfig {
                expected_interval_ns: S,
                ..SeriesConfig::default()
            })
            .build()
            .unwrap(),
    ))
    .unwrap();
    f.observe(&smp(1, S, S, 0, 1.0), &mut out); // deadline 4s, earlier than scheduled
    out.clear();
    f.tick(4 * S, &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].verdict().threshold_version, 8);
}

fn summary_of(r: &Record) -> &SummaryRecord {
    match r {
        Record::Summary(s) => s,
        _ => panic!("not a summary: {r:?}"),
    }
}

#[test]
fn ladder_escalates_within_window_and_steps_down_per_window() {
    let c = SeriesConfig {
        budget: 2,
        sample_keep: 4,
        window_ns: S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    // Window 0: 40 samples of value 1.0.
    for k in 0..40 {
        f.observe(&smp(1, k, k, 0, 1.0), &mut out);
    }
    // 1, 2 pass; 3..=8 dedup (one run of 6); 9..=32 summarise; 33..=40 sample.
    let rungs: Vec<(Action, Rung, u32)> = out
        .iter()
        .map(|r| (r.verdict().action, r.verdict().rung, r.verdict().suppressed))
        .collect();
    assert_eq!(
        rungs,
        vec![
            (Action::Pass, Rung::Pass, 0),
            (Action::Pass, Rung::Pass, 0),
            (Action::Dedup, Rung::Dedup, 5), // run flushed on escalation, old rung
            (Action::Summarise, Rung::Summarise, 23), // 24 samples
            (Action::Sample, Rung::Sample, 0), // sample_counter 1
            (Action::Sample, Rung::Sample, 3), // sample_counter 5
        ]
    );
    let sm = summary_of(&out[3]);
    assert_eq!(sm.count, 24);
    assert_eq!(sm.sum, 24.0);
    assert_ne!(sm.verdict.flags & SUMMARISED, 0);
    assert_ne!(sm.verdict.flags & TOO_RAPID, 0);
    // 33..40: counters 1..8: kept 1 and 5; held 6,7,8 -> 3
    out.clear();
    // Window 1 (exactly one window later): prev = 40 -> target sample; stays at sample.
    f.observe(&smp(1, S, S, 0, 1.0), &mut out);
    // counter 9: 9 % 4 == 1 -> kept, reporting the 3 held at the end of window 0
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].verdict().action, out[0].verdict().suppressed),
        (Action::Sample, 3)
    );
    out.clear();
    // One more in window 1: counter 10 is dropped (held).
    f.observe(&smp(1, S + 1, S + 1, 0, 9.0), &mut out);
    assert!(out.is_empty());
    // Window 2: prev = 2 -> target pass, step down one: summarise. Leaving the
    // sample rung emits the held run (rung sample, action sample).
    f.observe(&smp(1, 2 * S, 2 * S, 0, 2.0), &mut out);
    assert_eq!(out.len(), 1, "{out:?}");
    let Record::Run(h) = out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(
        (h.count, h.value, h.first_ns, h.last_ns),
        (1, 9.0, S + 1, S + 1)
    );
    assert_eq!(
        (h.verdict.action, h.verdict.rung, h.verdict.suppressed),
        (Action::Sample, Rung::Sample, 0)
    );
    assert_ne!(h.verdict.flags & SUMMARISED, 0);
    out.clear();
    // Window 4 (two windows elapsed): prev = 0, step down: dedup. The summary
    // is flushed before re-choosing and keeps its build rung.
    f.observe(&smp(1, 4 * S, 4 * S, 0, 3.0), &mut out);
    assert_eq!(out.len(), 1);
    let sm = summary_of(&out[0]);
    assert_eq!(sm.count, 1);
    assert_eq!(sm.verdict.rung, Rung::Summarise);
    out.clear();
    // Window 5: pass. Run (built at dedup) flushed at roll, then the Sample.
    f.observe(&smp(1, 5 * S, 5 * S, 0, 4.0), &mut out);
    assert_eq!(out.len(), 2);
    assert!(matches!(
        out[0],
        Record::Run(RunRecord {
            count: 1,
            value: 3.0,
            ..
        })
    ));
    assert_eq!(out[0].verdict().rung, Rung::Dedup);
    assert_eq!(out[1].verdict().rung, Rung::Pass);
    assert_eq!(out[1].verdict().action, Action::Pass);
}

#[test]
fn sample_rung_keeps_one_in_k_and_reports_held() {
    let c = SeriesConfig {
        budget: 1,
        sample_keep: 3,
        window_ns: 100 * S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    for k in 0..30 {
        f.observe(&smp(1, k, k, 0, k as f64), &mut out);
    }
    // 1 pass; 2..=4 dedup (3 runs, distinct values); 5..=16 summarise; 17..=30 sample (14 samples)
    let samples: Vec<&Record> = out
        .iter()
        .filter(|r| r.verdict().action == Action::Sample)
        .collect();
    // counters 1..14: kept at 1, 4, 7, 10, 13
    assert_eq!(samples.len(), 5);
    let sup: Vec<u32> = samples.iter().map(|r| r.verdict().suppressed).collect();
    assert_eq!(sup, vec![0, 2, 2, 2, 2]);
    let before = out.len();
    f.flush(&mut out);
    // held: counter 14 -> 1 sample
    let tail = &out[before..];
    assert_eq!(tail.len(), 1);
    let Record::Run(r) = tail[0] else { panic!() };
    assert_eq!(
        (r.count, r.value, r.verdict.suppressed, r.verdict.action),
        (1, 29.0, 0, Action::Sample)
    );
    assert_eq!(r.verdict.flags & SUMMARISED, SUMMARISED);
    let total: u64 = out.iter().map(|r| r.accounts_for()).sum();
    assert_eq!(total, 30);
}

#[test]
fn dedup_extends_on_equal_bits_only() {
    let c = SeriesConfig {
        budget: 3,
        window_ns: 100 * S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    // 3 pass, then up to 12 at the dedup rung.
    let vals = [9.0, 9.0, 9.0, 2.0, 2.0, 2.0, 0.0, -0.0, f64::NAN, f64::NAN];
    for (k, v) in vals.iter().enumerate() {
        f.observe(&smp(1, k as i64, k as i64, 0, *v), &mut out);
    }
    f.flush(&mut out);
    let runs: Vec<(u64, u64)> = out
        .iter()
        .filter_map(|r| match r {
            Record::Run(r) => Some((r.value.to_bits(), r.count)),
            _ => None,
        })
        .collect();
    assert_eq!(
        runs,
        vec![
            (2f64.to_bits(), 3),
            (0f64.to_bits(), 1),
            ((-0f64).to_bits(), 1),
            (f64::NAN.to_bits(), 2)
        ]
    );
    // NaN run carries CORRUPT from both samples.
    assert_ne!(out.last().unwrap().verdict().flags & CORRUPT, 0);
}

#[test]
fn summary_fields() {
    let c = SeriesConfig {
        budget: 1,
        window_ns: 100 * S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    // 1 pass, 2..=4 dedup, 5.. summarise
    let vals = [0.0, 0.0, 0.0, 0.0, 3.0, f64::NAN, -1.0, 0.5, 7.0, 0.0];
    for (k, v) in vals.iter().enumerate() {
        f.observe(&smp(1, k as i64, 10 + k as i64, 0, *v), &mut out);
    }
    f.flush(&mut out);
    let sm = summary_of(out.last().unwrap());
    assert_eq!(sm.count, 6);
    assert_eq!(sm.sum, 3.0 + -1.0 + 0.5 + 7.0 + 0.0);
    assert_eq!((sm.min, sm.max, sm.last), (-1.0, 7.0, 0.0));
    assert_eq!((sm.first_ns, sm.last_ns), (14, 19));
    assert_eq!(
        (sm.sketch.zero, sm.sketch.negative, sm.sketch.nonfinite),
        (1, 1, 1)
    );
    assert_eq!(sm.sketch.total(), 6);
    assert_ne!(sm.verdict.flags & CORRUPT, 0);
    assert_eq!(sm.verdict.suppressed, 5);
}

#[test]
fn flush_accounts_and_orders_by_series() {
    let c = SeriesConfig {
        budget: 1,
        window_ns: 100 * S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    for s in [30u64, 10, 20] {
        for k in 0..3 {
            f.observe(&smp(s, k, k, 0, 1.0), &mut out);
        }
    }
    let before = out.len();
    f.flush(&mut out);
    let ser: Vec<u64> = out[before..].iter().map(|r| r.series()).collect();
    assert_eq!(ser, vec![10, 20, 30]);
    let total: u64 = out.iter().map(|r| r.accounts_for()).sum();
    assert_eq!(total, 9);
    // Second flush is a no-op.
    let n = out.len();
    f.flush(&mut out);
    assert_eq!(out.len(), n);
}

#[test]
fn cardinality_cap_passes_unchecked() {
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(quiet())
            .max_series(2)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    assert_eq!(flags_of(&mut f, smp(1, 0, 0, 0, 1.0)), 0);
    assert_eq!(flags_of(&mut f, smp(2, 0, 0, 0, 1.0)), 0);
    let out = obs(&mut f, smp(3, 0, 0, 0, f64::NAN));
    let v = out[0].verdict();
    assert_eq!(
        (v.flags, v.action, v.confidence),
        (UNCHECKED, Action::Pass, 223)
    );
    assert_eq!(f.stats().overflow_series, 1);
    // Existing series still checked.
    assert_ne!(flags_of(&mut f, smp(1, 1, 1, 0, f64::NAN)) & CORRUPT, 0);
    assert_eq!(f.stats().series_count, 2);
}

#[test]
fn cold_flags_apply_until_expiry_then_unchecked() {
    let entry = SeriesEntry {
        config: quiet(),
        cold_flags: ZEROED | 1 << 5,
        cold_valid_until_ns: 10 * S,
    };
    let t = Arc::new(
        ThresholdTable::builder(2)
            .default_config(quiet())
            .cold_enabled(true)
            .series_entry(1, entry)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let a = obs(&mut f, smp(1, S, S, 0, 1.0));
    let v = a[0].verdict();
    assert_eq!(v.flags, ZEROED, "non-cold bits are masked off");
    assert_eq!((v.action, v.confidence), (Action::Annotate, 95));
    assert_eq!(
        flags_of(&mut f, smp(1, 10 * S - 1, 10 * S - 1, 0, 2.0)),
        ZEROED
    );
    assert_eq!(flags_of(&mut f, smp(1, 10 * S, 10 * S, 0, 3.0)), UNCHECKED);
    // Series without an entry under cold_enabled: unchecked.
    assert_eq!(flags_of(&mut f, smp(2, 10 * S, 10 * S, 0, 3.0)), UNCHECKED);
    // Cold disabled and expired: nothing.
    let t2 = Arc::new(
        ThresholdTable::builder(3)
            .default_config(quiet())
            .series_entry(1, entry)
            .build()
            .unwrap(),
    );
    f.publish(t2).unwrap();
    let out = obs(&mut f, smp(1, 11 * S, 11 * S, 0, 3.0));
    assert_eq!(out[0].verdict().flags, 0);
    assert_eq!(out[0].verdict().threshold_version, 3);
}

#[test]
fn decreasing_arrival_is_clamped_to_now() {
    let c = SeriesConfig {
        expected_interval_ns: S,
        warmup: 0,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    obs(&mut f, smp(1, 10 * S, 10 * S, 0, 1.0));
    // arrival 5s < now 10s: treated as 10s; lag = 10s - 9s = 1s
    let out = obs(&mut f, smp(1, 9 * S, 5 * S, 0, 1.0));
    assert_eq!(out[0].verdict().lag_ms, 1000);
    assert_eq!(f.stats().now_ns, 10 * S);
}

#[test]
fn verdict_bytes_round_trip() {
    let v = Verdict {
        confidence: 95,
        action: Action::Summarise,
        flags: CORRUPT | SUMMARISED,
        suppressed: 0x01020304,
        lag_ms: 0xA0B0C0D0,
        format_version: 1,
        rung: Rung::Summarise,
        threshold_version: 0xBEEF,
    };
    let b = v.to_bytes();
    assert_eq!(
        b,
        [
            95, 3, 0x08, 0x08, 4, 3, 2, 1, 0xD0, 0xC0, 0xB0, 0xA0, 1, 2, 0xEF, 0xBE
        ]
    );
    assert_eq!(Verdict::from_bytes(&b), Ok(v));
    let mut bad = b;
    bad[3] = 0x10;
    assert_eq!(
        Verdict::from_bytes(&bad),
        Err(VerdictError::ReservedFlags(0x1008))
    );
    let mut bad = b;
    bad[1] = 6;
    assert!(Verdict::from_bytes(&bad).is_err());
}

#[test]
fn confidence_penalties() {
    assert_eq!(confidence(0), 255);
    assert_eq!(confidence(CORRUPT), 55);
    assert_eq!(confidence(CORRUPT | OVERFLOW), 0);
    assert_eq!(confidence(TOO_RAPID | SUMMARISED), 239);
    assert_eq!(confidence(MISSING | UNCHECKED), 95);
}

#[test]
fn invalid_config_rejected() {
    let bad = SeriesConfig {
        window_ns: 0,
        ..SeriesConfig::default()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .default_config(bad)
            .build()
            .unwrap_err(),
        ConfigError::WindowNs(None)
    );
    let bad = SeriesConfig {
        sample_keep: 0,
        ..SeriesConfig::default()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .series(5, bad)
            .build()
            .unwrap_err(),
        ConfigError::SampleKeep(Some(5))
    );
}

#[test]
fn per_series_config_lookup() {
    let t = ThresholdTable::builder(1)
        .series(
            5,
            SeriesConfig {
                kind: Kind::Counter,
                ..SeriesConfig::default()
            },
        )
        .series(
            5,
            SeriesConfig {
                kind: Kind::Delta,
                ..SeriesConfig::default()
            },
        )
        .series(
            6,
            SeriesConfig {
                budget: 3,
                ..SeriesConfig::default()
            },
        )
        .build()
        .unwrap();
    assert_eq!(t.lookup(5).config.kind, Kind::Delta, "last entry wins");
    assert_eq!(t.lookup(6).config.budget, 3);
    assert_eq!(t.lookup(7).config, SeriesConfig::default());
}

#[test]
fn shared_table_sync() {
    let t1 = table(quiet());
    let shared = SharedTable::new(t1.clone());
    let mut f = Filter::new(t1);
    assert!(!f.sync(&shared));
    shared.publish(Arc::new(
        ThresholdTable::builder(9)
            .default_config(quiet())
            .build()
            .unwrap(),
    ));
    assert!(f.sync(&shared));
    assert_eq!(
        obs(&mut f, smp(1, 0, 0, 0, 1.0))[0]
            .verdict()
            .threshold_version,
        9
    );
}

#[test]
fn infrequent_warmup_uses_pre_sample_count() {
    let c = SeriesConfig {
        expected_interval_ns: S,
        infrequent_factor: 2,
        warmup: 2,
        stale_factor: 1000,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let i = |f: &mut Filter, t: i64| flags_of(f, smp(1, t, t, 0, t as f64)) & INFREQUENT != 0;
    assert!(!i(&mut f, 0));
    assert!(!i(&mut f, 25 * S)); // ewma 4s > 2s, but pre-sample count 1 < 2
    assert!(i(&mut f, 26 * S)); // ewma 3.625s, count 2
}

#[test]
fn rev2_missing_gap_not_fed_into_interval_ewma() {
    let c = SeriesConfig {
        expected_interval_ns: S,
        stale_factor: 3,
        infrequent_factor: 2,
        warmup: 0,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    for k in 0..5 {
        f.observe(&smp(1, k * S, k * S, 0, 1.0), &mut out);
    }
    out.clear();
    // 60 s gap: reported missing at 7 s, then the sample carries MISSING but
    // not INFREQUENT (the gap is not fed into the EWMA), nor do the next ones.
    f.observe(&smp(1, 64 * S, 64 * S, 0, 1.0), &mut out);
    assert!(
        matches!(out[0], Record::Missing(MissingRecord { deadline_ns, .. }) if deadline_ns == 7 * S)
    );
    assert_eq!(out[1].verdict().flags & (MISSING | INFREQUENT), MISSING);
    assert_eq!(
        flags_of(&mut f, smp(1, 65 * S, 65 * S, 0, 1.0)) & INFREQUENT,
        0
    );
    // Without a missing report (tick-free, but deadline far), a long gap does raise INFREQUENT.
    let mut g = Filter::new(table(SeriesConfig {
        stale_factor: 1000,
        ..c
    }));
    for k in 0..5 {
        g.observe(&smp(1, k * S, k * S, 0, 1.0), &mut out);
    }
    assert_ne!(
        flags_of(&mut g, smp(1, 64 * S, 64 * S, 0, 1.0)) & INFREQUENT,
        0
    );
}

#[test]
fn rev2_future_timestamp_does_not_advance_last_event() {
    let mut f = Filter::new(table(quiet()));
    assert_eq!(flags_of(&mut f, smp(1, 10 * S, 10 * S, 0, 1.0)), 0);
    // event 1 hour in the future: CORRUPT, but last_event stays at 10 s
    assert_eq!(flags_of(&mut f, smp(1, 3600 * S, 11 * S, 0, 2.0)), CORRUPT);
    assert_eq!(
        flags_of(&mut f, smp(1, 12 * S, 12 * S, 0, 3.0)) & OUT_OF_ORDER,
        0
    );
}

#[test]
fn rev2_out_of_order_sample_does_not_replace_value_or_overflow_counter() {
    let mut f = Filter::new(table(SeriesConfig {
        kind: Kind::Counter,
        ..quiet()
    }));
    assert_eq!(flags_of(&mut f, smp(1, 10 * S, 10 * S, 2, 100.0)), 0);
    // held-back counter sample: OOO, not OVERFLOW
    assert_eq!(
        flags_of(&mut f, smp(1, 9 * S, 11 * S, 1, 90.0)),
        OUT_OF_ORDER
    );
    // last_value is still 100: 95 is a decrease (OVERFLOW), 105 is fine
    assert_eq!(flags_of(&mut f, smp(1, 12 * S, 12 * S, 3, 105.0)), 0);
    let mut g = Filter::new(table(SeriesConfig {
        kind: Kind::Counter,
        ..quiet()
    }));
    flags_of(&mut g, smp(1, 10 * S, 10 * S, 2, 100.0));
    flags_of(&mut g, smp(1, 9 * S, 11 * S, 1, 90.0));
    assert_eq!(flags_of(&mut g, smp(1, 12 * S, 12 * S, 3, 95.0)), OVERFLOW);
}

#[test]
fn rev3_held_flags_carried_and_held_run_on_missing() {
    let c = SeriesConfig {
        budget: 1,
        sample_keep: 3,
        window_ns: 100 * S,
        expected_interval_ns: S,
        ..SeriesConfig::default()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    // 1 pass, 2..=4 dedup, 5..=16 summarise, 17.. sample (counter from 1)
    for k in 0..16 {
        f.observe(&smp(1, k, k, 0, 1.0), &mut out);
    }
    out.clear();
    f.observe(&smp(1, 16, 16, 0, 1.0), &mut out); // counter 1: kept; summary flushed first
    assert_eq!(out.len(), 2);
    out.clear();
    f.observe(&smp(1, 17, 17, 0, f64::NAN), &mut out); // dropped, CORRUPT held
    f.observe(&smp(1, 18, 18, 0, 5.0), &mut out); // dropped
    f.observe(&smp(1, 19, 19, 0, 1.0), &mut out); // counter 4: kept, carries CORRUPT
    assert_eq!(out.len(), 1);
    let v = out[0].verdict();
    assert_eq!((v.action, v.suppressed), (Action::Sample, 2));
    assert_ne!(
        v.flags & CORRUPT,
        0,
        "held flags carried by the next kept sample"
    );
    out.clear();
    f.observe(&smp(1, 20, 20, 0, f64::NAN), &mut out); // dropped
    // Staleness: held run (after any pending) then Missing.
    f.tick(10 * S, &mut out);
    assert_eq!(out.len(), 2, "{out:?}");
    let Record::Run(h) = out[0] else { panic!() };
    assert!(h.value.is_nan());
    assert_eq!(
        (h.count, h.verdict.rung, h.verdict.action),
        (1, Rung::Sample, Action::Sample)
    );
    assert_eq!(
        h.verdict.flags & (CORRUPT | SUMMARISED),
        CORRUPT | SUMMARISED
    );
    assert!(matches!(out[1], Record::Missing(_)));
}

#[test]
fn rev3_sample_counter_resets_on_entering_sample_rung() {
    let c = SeriesConfig {
        budget: 1,
        sample_keep: 4,
        window_ns: S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    // Window 0: 18 samples: 17, 18 at sample rung (counters 1, 2).
    for k in 0..18 {
        f.observe(&smp(1, k, k, 0, 1.0), &mut out);
    }
    // Window 1 (prev 18 -> sample stays): counters 3, 4 dropped, then window 2
    // with prev 2 -> summarise; window 3 with 17 samples re-enters sample: counter restarts at 1.
    f.observe(&smp(1, S, S, 0, 1.0), &mut out);
    f.observe(&smp(1, 2 * S, 2 * S, 0, 1.0), &mut out);
    out.clear();
    for k in 0..17 {
        f.observe(&smp(1, 3 * S + k, 3 * S + k, 0, 1.0), &mut out);
    }
    let last = out.last().unwrap().verdict();
    assert_eq!(
        (last.action, last.rung, last.suppressed),
        (Action::Sample, Rung::Sample, 0),
        "{out:?}"
    );
}

#[test]
fn rev3_publish_rejects_non_increasing_version() {
    let mut f = Filter::new(table(quiet())); // version 7
    let same = Arc::new(ThresholdTable::builder(7).build().unwrap());
    assert_eq!(
        f.publish(same),
        Err(PublishError::StaleVersion {
            current: 7,
            offered: 7
        })
    );
    assert_eq!(f.stats().rejected_tables, 1);
    assert_eq!(f.table().version(), 7);
    let shared = SharedTable::new(Arc::new(ThresholdTable::builder(3).build().unwrap()));
    assert!(!f.sync(&shared));
    assert!(
        !f.sync(&shared),
        "a rejected shared table is not re-offered"
    );
    assert_eq!(f.stats().rejected_tables, 2);
}

#[test]
fn rev3_neg_infinity_is_overflow_only() {
    let mut f = Filter::new(table(SeriesConfig {
        min: 0.0,
        ..quiet()
    }));
    assert_eq!(
        flags_of(&mut f, smp(1, S, S, 0, f64::NEG_INFINITY)),
        OVERFLOW
    );
}

#[test]
fn rev3_cold_bits_applied_at_emission_to_runs_and_missing() {
    let entry = SeriesEntry {
        config: SeriesConfig {
            budget: 1,
            window_ns: 100 * S,
            expected_interval_ns: S,
            ..SeriesConfig::default()
        },
        cold_flags: DEGRADATION,
        cold_valid_until_ns: 2 * S,
    };
    let t = Arc::new(
        ThresholdTable::builder(1)
            .cold_enabled(true)
            .series_entry(1, entry)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let mut out = Vec::new();
    f.observe(&smp(1, 0, 0, 0, 1.0), &mut out);
    f.observe(&smp(1, 1, 1, 0, 1.0), &mut out); // dedup run, built while cold flags valid
    f.tick(5 * S, &mut out); // run flushed at 5 s (expired): UNCHECKED, not DEGRADATION
    let fl: Vec<u16> = out.iter().map(|r| r.verdict().flags).collect();
    assert_eq!(
        fl,
        vec![
            DEGRADATION,
            SUMMARISED | TOO_RAPID | UNCHECKED,
            MISSING | UNCHECKED
        ]
    );
}

#[test]
fn rev4_nan_bounds_invalid() {
    for c in [
        SeriesConfig {
            min: f64::NAN,
            ..SeriesConfig::default()
        },
        SeriesConfig {
            max: f64::NAN,
            ..SeriesConfig::default()
        },
        SeriesConfig {
            max_step: f64::NAN,
            ..SeriesConfig::default()
        },
    ] {
        assert_eq!(
            ThresholdTable::builder(1).series(4, c).build().unwrap_err(),
            ConfigError::NanBound(Some(4))
        );
    }
    let c = SeriesConfig {
        min: 2.0,
        max: 1.0,
        ..SeriesConfig::default()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .default_config(c)
            .build()
            .unwrap_err(),
        ConfigError::MinMax(None)
    );
    let c = SeriesConfig {
        budget: 0,
        ..SeriesConfig::default()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .default_config(c)
            .build()
            .unwrap_err(),
        ConfigError::Budget(None)
    );
    let c = SeriesConfig {
        expected_interval_ns: 0,
        ..SeriesConfig::default()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .default_config(c)
            .build()
            .unwrap_err(),
        ConfigError::ExpectedInterval(None)
    );
}

#[test]
fn rev4_window_length_change_keeps_window_start() {
    let c = SeriesConfig {
        budget: 2,
        window_ns: S,
        ..quiet()
    };
    let mut f = Filter::new(table(c));
    let mut out = Vec::new();
    f.observe(&smp(1, 0, 0, 0, 1.0), &mut out); // window [0, 1s)
    f.observe(&smp(1, 1, 1, 0, 2.0), &mut out);
    let c10 = SeriesConfig {
        window_ns: 10 * S,
        ..c
    };
    f.publish(Arc::new(
        ThresholdTable::builder(8)
            .default_config(c10)
            .build()
            .unwrap(),
    ))
    .unwrap();
    // 1.5 s < 0 + 10 s: same window, so the third sample exceeds the budget.
    out.clear();
    f.observe(&smp(1, S + S / 2, S + S / 2, 0, 3.0), &mut out);
    assert!(out.is_empty(), "no roll, no flush: {out:?}");
    f.flush(&mut out);
    assert_eq!(out.len(), 1);
    assert_ne!(out[0].verdict().flags & TOO_RAPID, 0);
}

fn ep(series: u64, t: i64, seq: u64, value: f64, start_ns: i64) -> Sample {
    Sample {
        start_ns,
        ..smp(series, t, t, seq, value)
    }
}

#[test]
fn rev6_epoch_change_resets_counter_and_seq() {
    let mut f = Filter::new(table(SeriesConfig {
        kind: Kind::Counter,
        ..quiet()
    }));
    assert_eq!(flags_of(&mut f, ep(1, S, 10, 100.0, 5)), 0);
    assert_eq!(flags_of(&mut f, ep(1, 2 * S, 11, 110.0, 5)), 0);
    // Restart: newer epoch, counter and seq start again: neither OVERFLOW nor OUT_OF_ORDER.
    assert_eq!(flags_of(&mut f, ep(1, 3 * S, 1, 3.0, 7)), 0);
    assert_eq!(flags_of(&mut f, ep(1, 4 * S, 2, 4.0, 7)), 0);
    // A late sample from the old epoch is out of order.
    assert_eq!(
        flags_of(&mut f, ep(1, 5 * S, 12, 120.0, 5)) & OUT_OF_ORDER,
        OUT_OF_ORDER
    );
    // Without a declared epoch a decrease is still OVERFLOW.
    assert_ne!(flags_of(&mut f, ep(1, 6 * S, 3, 1.0, 0)) & OVERFLOW, 0);
    // Epoch change with seq 0 resets last_seq to 0.
    assert_eq!(flags_of(&mut f, ep(1, 7 * S, 0, 0.5, 9)), 0);
    assert_eq!(flags_of(&mut f, ep(1, 8 * S, 1, 1.5, 9)), 0);
}

#[test]
fn rev6_retire_flushes_frees_and_emits_no_missing() {
    let c = SeriesConfig {
        budget: 1,
        window_ns: 100 * S,
        expected_interval_ns: S,
        ..SeriesConfig::default()
    };
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(c)
            .max_series(2)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let mut out = Vec::new();
    f.observe(&smp(1, 0, 0, 0, 1.0), &mut out);
    f.observe(&smp(1, 1, 1, 0, 1.0), &mut out); // pending run
    f.observe(&smp(2, 2, 2, 0, 1.0), &mut out);
    out.clear();
    f.retire(1, &mut out);
    assert_eq!(out.len(), 1);
    assert!(matches!(
        out[0],
        Record::Run(RunRecord {
            series: 1,
            count: 1,
            ..
        })
    ));
    assert_eq!(f.stats().series_count, 1);
    f.retire(1, &mut out); // unknown: nothing
    f.retire(99, &mut out);
    assert_eq!(out.len(), 1);
    // No Missing for the retired series; series 2 still fires.
    out.clear();
    f.tick(100 * S, &mut out);
    let ser: Vec<u64> = out.iter().map(|r| r.series()).collect();
    assert_eq!(ser, vec![2]);
    // The slot is reused: a third series fits under max_series 2, and 1 comes back as new.
    out.clear();
    assert_eq!(flags_of(&mut f, smp(3, 101 * S, 101 * S, 0, 1.0)), 0);
    let fl = flags_of(&mut f, smp(1, 101 * S, 101 * S, 0, 1.0));
    assert_eq!(fl, UNCHECKED, "cap: 2 and 3 live");
    f.retire(3, &mut out);
    assert_eq!(
        flags_of(&mut f, smp(1, 102 * S, 102 * S, 0, 1.0)),
        0,
        "new series, no MISSING"
    );
}

#[test]
fn rev6_retire_churn_keeps_index_consistent() {
    // Many creates and retires through a small table exercise backward-shift deletion.
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(quiet())
            .max_series(16)
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let mut live: std::collections::BTreeSet<u64> = Default::default();
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut out = Vec::new();
    for step in 0..20_000i64 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let id = x % 40;
        if x & 0x100 == 0 && live.contains(&id) {
            f.retire(id, &mut out);
            live.remove(&id);
        } else {
            out.clear();
            f.observe(&smp(id, step, step, 0, 1.0), &mut out);
            let s = out
                .iter()
                .find(|r| matches!(r, Record::Sample { .. }))
                .unwrap();
            if live.contains(&id) {
                assert_ne!(
                    s.verdict().flags,
                    UNCHECKED,
                    "existing series must be found"
                );
            } else if live.len() < 16 {
                assert_ne!(s.verdict().flags, UNCHECKED);
                live.insert(id);
            } else {
                assert_eq!(s.verdict().flags, UNCHECKED);
            }
        }
        assert_eq!(f.stats().series_count, live.len());
    }
}

#[test]
fn rev6_class_configuration() {
    let t = Arc::new(
        ThresholdTable::builder(1)
            .default_config(quiet())
            .class(
                3,
                SeriesConfig {
                    max: 10.0,
                    ..quiet()
                },
            )
            .series(
                7,
                SeriesConfig {
                    max: 1000.0,
                    ..quiet()
                },
            )
            .build()
            .unwrap(),
    );
    let mut f = Filter::new(t);
    let s = |id, class| Sample {
        class,
        ..smp(id, S, S, 0, 50.0)
    };
    assert_eq!(flags_of(&mut f, s(1, 3)), OVERFLOW, "class entry");
    assert_eq!(flags_of(&mut f, s(2, 4)), 0, "class without entry: default");
    assert_eq!(
        flags_of(&mut f, s(7, 3)),
        0,
        "per-series entry wins over class"
    );
    let bad = SeriesConfig {
        window_ns: 0,
        ..quiet()
    };
    assert_eq!(
        ThresholdTable::builder(1)
            .class(5, bad)
            .build()
            .unwrap_err(),
        ConfigError::Class(5)
    );
}
