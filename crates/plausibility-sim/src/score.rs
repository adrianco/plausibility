//! Scoring verdicts against ground truth (ADR 12).
//!
//! - An injection is **detected** if a record for one of its series carries
//!   the hazard's flag and the record's time span overlaps
//!   `[start_ns, end_ns + grace]`, with grace = 3 × the largest expected
//!   interval among the injection's series.
//! - **Time to detect** is the first such record's time (clamped to the
//!   injection start) minus the start.
//! - **False positives**: samples on series with no active injection
//!   (outside every `[start, end + grace]` window of every injection on that
//!   series) whose record carries any hazard flag (bits 0 to 9), over all
//!   such samples. A record stands for `1 + suppressed` samples; a `missing`
//!   record counts as one. For `missing` and `infrequent` injections the
//!   window is extended by the settling time of the interval EWMA (shift 3):
//!   the number of expected intervals for the excess `(gap/E)/8` (missing) or
//!   `factor - 1` (infrequent) to decay below 1 by 7/8 per sample, plus one,
//!   because a correct filter keeps flagging `INFREQUENT` until it settles.
//! - Hazards without a verdict flag (control and model hazards) are listed
//!   with their injection count and zero detections until those filters exist.

use plausibility_corpus::{
    FalsePositive, HazardScore, OutputRecord, ScoreReport, SeriesId, TruthRecord, flags,
};
use std::collections::{BTreeMap, HashMap};

pub fn hazard_path(h: &str) -> &'static str {
    match h {
        "zeroed" | "coordination" | "degradation" => "cold",
        "conflicting_action" => "control",
        "stale_runbook" | "wrong_bottleneck" => "model",
        _ => "hot",
    }
}

struct Inj<'a> {
    hazard: &'a str,
    series: &'a [SeriesId],
    start: i64,
    window_end: i64,
    /// End of the false-positive exclusion window (window_end plus settling).
    fp_end: i64,
}

/// Settling time of the interval EWMA after an injection that stretches intervals.
fn settle_ns(hazard: &str, start: i64, end: i64, e: i64, params: &serde_json::Value) -> i64 {
    if e <= 0 {
        return 0;
    }
    let mut excess = match hazard {
        "missing" => (end - start) as f64 / e as f64 / 8.0,
        "infrequent" => params.get("factor").and_then(|f| f.as_f64()).unwrap_or(2.5) - 1.0,
        "degradation" => 1.5,
        _ => return 0,
    };
    let mut n = 1i64;
    while excess > 1.0 && n < 1000 {
        excess *= 7.0 / 8.0;
        n += 1;
    }
    n.saturating_mul(e)
}

pub fn score(truth: &[TruthRecord], output: &[OutputRecord]) -> ScoreReport {
    let mut scenario = String::new();
    let mut seed = 0;
    let mut interval: HashMap<SeriesId, i64> = HashMap::new();
    for r in truth {
        match r {
            TruthRecord::Meta {
                scenario: s,
                seed: sd,
                ..
            } => {
                scenario = s.clone();
                seed = *sd;
            }
            TruthRecord::Series {
                series,
                expected_interval_ns,
                ..
            } => {
                interval.insert(*series, *expected_interval_ns);
            }
            _ => {}
        }
    }
    let mut injs = Vec::new();
    for r in truth {
        if let TruthRecord::Injection {
            hazard,
            series,
            start_ns,
            end_ns,
            params,
            ..
        } = r
        {
            let e = series
                .iter()
                .map(|s| interval.get(s).copied().unwrap_or(10_000_000_000))
                .max()
                .unwrap_or(0);
            let window_end = end_ns.saturating_add(3 * e);
            let fp_end =
                window_end.saturating_add(settle_ns(hazard, *start_ns, *end_ns, e, params));
            injs.push(Inj {
                hazard,
                series,
                start: *start_ns,
                window_end,
                fp_end,
            });
        }
    }
    // Active windows per series.
    let mut windows: HashMap<SeriesId, Vec<(i64, i64)>> = HashMap::new();
    for i in &injs {
        for s in i.series {
            windows.entry(*s).or_default().push((i.start, i.fp_end));
        }
    }
    let mut by_series: HashMap<SeriesId, Vec<usize>> = HashMap::new();
    let mut flagged = 0u64;
    let mut clean = 0u64;
    let mut unchecked = 0u64;
    for (k, rec) in output.iter().enumerate() {
        let v = rec.verdict();
        let n = rec.sample_count().max(1);
        if v.flags & flags::UNCHECKED != 0 {
            unchecked += rec.sample_count();
        }
        let s = rec.series();
        let (t0, t1) = rec.time_span();
        let active = windows
            .get(&s)
            .is_some_and(|w| w.iter().any(|&(a, b)| t1 >= a && t0 <= b));
        if !active {
            clean += n;
            if v.flags & flags::HAZARD_MASK != 0 {
                flagged += n;
            }
        }
        if v.flags & flags::HAZARD_MASK != 0 {
            by_series.entry(s).or_default().push(k);
        }
    }

    let mut per: BTreeMap<String, (u64, u64, Vec<i64>)> = BTreeMap::new();
    for i in &injs {
        let e = per.entry(i.hazard.to_string()).or_default();
        e.0 += 1;
        let Some(bit) = flags::for_hazard(i.hazard) else {
            continue;
        };
        let mut first: Option<i64> = None;
        for s in i.series {
            for &k in by_series.get(s).map(Vec::as_slice).unwrap_or(&[]) {
                let rec = &output[k];
                if rec.verdict().flags & bit == 0 {
                    continue;
                }
                let (t0, t1) = rec.time_span();
                if t1 >= i.start && t0 <= i.window_end {
                    let t = t0.max(i.start);
                    first = Some(first.map_or(t, |f| f.min(t)));
                }
            }
        }
        if let Some(f) = first {
            e.1 += 1;
            e.2.push((f - i.start) / 1_000_000);
        }
    }
    let hazards = per
        .into_iter()
        .map(|(h, (n, d, mut ttd))| {
            ttd.sort_unstable();
            let p50 = (!ttd.is_empty()).then(|| ttd[(ttd.len() - 1) / 2]);
            let path = Some(hazard_path(&h).to_string());
            (
                h,
                HazardScore {
                    injections: n,
                    detected: d,
                    detection_rate: if n > 0 { d as f64 / n as f64 } else { 0.0 },
                    ttd_ms_p50: p50,
                    ttd_ms_max: ttd.last().copied(),
                    path,
                },
            )
        })
        .collect();
    ScoreReport {
        scenario,
        seed,
        hazards,
        false_positive: FalsePositive {
            flagged_samples: flagged,
            clean_samples: clean,
            rate: if clean > 0 {
                flagged as f64 / clean as f64
            } else {
                0.0
            },
        },
        unchecked_samples: unchecked,
    }
}
