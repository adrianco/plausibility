//! A **non-normative** flag oracle: the hot-path checks of
//! `docs/spec/hot-path.md` section 6 (revision 6 rules: counter epochs, retire, classes) (missing, overflow, corrupt, out of
//! order, too rapid, infrequent, delayed), applied per sample with no spike
//! ladder: every sample is emitted as a `sample` record at rung `pass`.
//!
//! It exists so the simulator can check its own scenarios (that each injected
//! hazard is detectable and the clean run has near-zero false positives)
//! without depending on `plausibility-core`. It is not a conformance
//! reference; the Lean model is.

use plausibility_corpus::{
    Action, InputRecord, MetricKind, OutputRecord, Rung, SeriesConfig, SeriesId, ThresholdTable,
    Verdict, flags,
};
use std::collections::{BTreeSet, HashMap};

struct St {
    cfg: SeriesConfig,
    count: u64,
    last_event: i64,
    last_arrival: i64,
    last_seq: u64,
    last_start: i64,
    last_value: f64,
    has_value: bool,
    interval_ewma: i64,
    lag_ewma: i64,
    deadline: i64,
    missing_reported: bool,
    window_start: i64,
    window_count: u32,
}

fn ewma(e: i64, x: i64) -> i64 {
    e + (x.saturating_sub(e)).div_euclid(8)
}

fn confidence(f: u16) -> u8 {
    let pen = [
        (flags::CORRUPT, 200u32),
        (flags::OVERFLOW, 160),
        (flags::ZEROED, 160),
        (flags::MISSING, 128),
        (flags::OUT_OF_ORDER, 96),
        (flags::COORDINATION, 96),
        (flags::DELAYED, 64),
        (flags::DEGRADATION, 64),
        (flags::INFREQUENT, 48),
        (flags::UNCHECKED, 32),
        (flags::TOO_RAPID, 16),
    ];
    let p: u32 = pen.iter().filter(|(b, _)| f & b != 0).map(|(_, p)| p).sum();
    255u32.saturating_sub(p) as u8
}

fn verdict(f: u16, lag_ms: u32, tv: u16, missing: bool) -> Verdict {
    Verdict {
        confidence: confidence(f),
        action: if missing {
            Action::Missing
        } else if f & flags::HAZARD_MASK != 0 {
            Action::Annotate
        } else {
            Action::Pass
        },
        flags: f,
        suppressed: 0,
        lag_ms,
        format_version: 1,
        rung: Rung::Pass,
        threshold_version: tv,
    }
}

pub fn run(input: &[InputRecord]) -> Vec<OutputRecord> {
    let mut out = Vec::new();
    let mut table = ThresholdTable::default();
    let mut st: HashMap<SeriesId, St> = HashMap::new();
    let mut deadlines: BTreeSet<(i64, SeriesId)> = BTreeSet::new();
    let mut now = i64::MIN;

    let fire = |now: i64,
                st: &mut HashMap<SeriesId, St>,
                deadlines: &mut BTreeSet<(i64, SeriesId)>,
                out: &mut Vec<OutputRecord>,
                tv: u16| {
        while let Some(&(d, s)) = deadlines.first() {
            if d > now {
                break;
            }
            deadlines.pop_first();
            let Some(x) = st.get_mut(&s) else { continue };
            if x.deadline == d && !x.missing_reported {
                x.missing_reported = true;
                out.push(OutputRecord::Missing {
                    series: s,
                    deadline_ns: d,
                    verdict: verdict(flags::MISSING, 0, tv, true),
                });
            }
        }
    };

    for rec in input {
        match rec {
            InputRecord::Config(t) => table = t.clone(),
            InputRecord::Flush => {}
            InputRecord::Retire { series } => {
                st.remove(series);
            }
            InputRecord::Tick { now_ns } => {
                now = now.max(*now_ns);
                fire(
                    now,
                    &mut st,
                    &mut deadlines,
                    &mut out,
                    table.threshold_version,
                );
            }
            InputRecord::Sample(smp) => {
                now = now.max(smp.arrival_ns);
                fire(
                    now,
                    &mut st,
                    &mut deadlines,
                    &mut out,
                    table.threshold_version,
                );
                let x = st.entry(smp.series).or_insert_with(|| {
                    let cfg = table.config_for_class(smp.series, smp.class);
                    St {
                        count: 0,
                        last_event: i64::MIN,
                        last_arrival: now,
                        last_seq: 0,
                        last_start: 0,
                        last_value: f64::NAN,
                        has_value: false,
                        interval_ewma: cfg.expected_interval_ns,
                        lag_ewma: 0,
                        deadline: now
                            .saturating_add(i64::from(cfg.stale_factor) * cfg.expected_interval_ns),
                        missing_reported: false,
                        window_start: now.div_euclid(cfg.window_ns) * cfg.window_ns,
                        window_count: 0,
                        cfg,
                    }
                });
                x.cfg = table.config_for_class(smp.series, smp.class);
                let c = &x.cfg;
                let epoch_change =
                    smp.start_ns != 0 && x.last_start != 0 && smp.start_ns > x.last_start;
                let old_epoch =
                    smp.start_ns != 0 && x.last_start != 0 && smp.start_ns < x.last_start;
                let v = smp.value;
                let mut f = 0u16;
                if x.missing_reported {
                    f |= flags::MISSING;
                }
                // Out of order (needed first: it gates the counter rule).
                let dup = smp.event_ns == x.last_event
                    && x.has_value
                    && v.to_bits() == x.last_value.to_bits();
                if (smp.seq != 0 && x.last_seq != 0 && smp.seq <= x.last_seq && !epoch_change)
                    || old_epoch
                    || smp.event_ns < x.last_event
                    || dup
                {
                    f |= flags::OUT_OF_ORDER;
                }
                let ooo = f & flags::OUT_OF_ORDER != 0;
                // Overflow.
                if (!v.is_nan() && v > c.max)
                    || (v == f64::INFINITY && c.max.is_finite())
                    || (v == f64::NEG_INFINITY && c.min.is_finite())
                {
                    f |= flags::OVERFLOW;
                }
                if c.kind == MetricKind::Counter
                    && ((x.has_value && v < x.last_value && !ooo && !epoch_change) || v < 0.0)
                {
                    f |= flags::OVERFLOW;
                }
                // Corrupt.
                let future = smp.event_ns > smp.arrival_ns.saturating_add(c.future_tolerance_ns);
                if v.is_nan()
                    || (v < c.min && c.kind != MetricKind::Counter && v.is_finite())
                    || (c.kind == MetricKind::Gauge
                        && x.has_value
                        && x.last_value.is_finite()
                        && v.is_finite()
                        && (v - x.last_value).abs() > c.max_step)
                    || future
                {
                    f |= flags::CORRUPT;
                }
                // Window and too rapid.
                if smp.arrival_ns >= x.window_start + c.window_ns {
                    x.window_count = 0;
                    x.window_start = smp.arrival_ns.div_euclid(c.window_ns) * c.window_ns;
                }
                x.window_count += 1;
                if x.window_count > c.budget {
                    f |= flags::TOO_RAPID;
                }
                // Delayed.
                let lag = smp.arrival_ns.saturating_sub(smp.event_ns);
                if x.count >= u64::from(c.warmup)
                    && lag
                        > c.lag_floor_ns
                            .max(i64::from(c.lag_factor).saturating_mul(x.lag_ewma))
                {
                    f |= flags::DELAYED;
                }
                // State update.
                let pre_count = x.count;
                if x.count > 0 && !x.missing_reported {
                    x.interval_ewma = ewma(x.interval_ewma, smp.arrival_ns - x.last_arrival);
                }
                if f & flags::DELAYED == 0 {
                    x.lag_ewma = ewma(x.lag_ewma, lag.max(0));
                }
                if !ooo {
                    if !future {
                        x.last_event = smp.event_ns;
                    }
                    if smp.seq != 0 || epoch_change {
                        x.last_seq = smp.seq;
                    }
                    if smp.start_ns != 0 {
                        x.last_start = smp.start_ns;
                    }
                }
                if !v.is_nan() && !ooo {
                    x.last_value = v;
                    x.has_value = true;
                }
                x.last_arrival = smp.arrival_ns;
                x.count += 1;
                x.deadline = smp
                    .arrival_ns
                    .saturating_add(i64::from(c.stale_factor) * c.expected_interval_ns);
                x.missing_reported = false;
                deadlines.insert((x.deadline, smp.series));
                if pre_count >= u64::from(c.warmup)
                    && x.interval_ewma > i64::from(c.infrequent_factor) * c.expected_interval_ns
                {
                    f |= flags::INFREQUENT;
                }
                let lag_ms = (lag / 1_000_000).clamp(0, i64::from(u32::MAX)) as u32;
                out.push(OutputRecord::Sample {
                    series: smp.series,
                    event_ns: smp.event_ns,
                    arrival_ns: smp.arrival_ns,
                    seq: smp.seq,
                    value: v,
                    verdict: verdict(f, lag_ms, table.threshold_version, false),
                });
            }
        }
    }
    out
}
