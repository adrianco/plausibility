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
//!   record counts as one. For `infrequent` (and `degradation`) injections
//!   the window is extended by the settling time of the interval EWMA (shift
//!   3): the expected intervals needed for the excess `factor - 1` to decay
//!   below 1 by 7/8 per sample, plus one. Since hot-path.md revision 2 a gap
//!   already reported missing is not fed into the EWMA, so `missing`
//!   injections need no settling; [`ScoreOptions::missing_settle`] restores
//!   the revision-1 allowance for comparison.
//! - **Benign events** (truth `event` lines): each flagged clean sample is
//!   attributed to the narrowest event (series-specific before zone-wide
//!   before global) whose window `[start, end + grace]`
//!   covers it on that series (an event with no series covers every series,
//!   or every series in `params.zone`), so each sample counts once. Clean
//!   samples no event covers are reported under `none`.
//! - Hazards without a sensor verdict flag (control and model hazards) are
//!   listed here with their injection count and zero detections; control
//!   hazards are scored against the control filter's verdicts by
//!   [`score_control`].

use plausibility_corpus::{
    ControlVerdict, EventScore, FalsePositive, HazardScore, ModelVerdict, OutputRecord,
    ScoreReport, SeriesId, TruthRecord, control_flags, flags, model_flags,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

pub fn hazard_path(h: &str) -> &'static str {
    match h {
        "zeroed" | "coordination" | "degradation" => "cold",
        "conflicting_action"
        | "not_provided"
        | "unsafe_action"
        | "action_too_early"
        | "action_too_late"
        | "wrong_sequence"
        | "stopped_too_soon"
        | "applied_too_long"
        | "control_coordination"
        | "control_degradation" => "control",
        "stale_runbook"
        | "wrong_bottleneck"
        | "model_mismatch"
        | "model_missing_inputs"
        | "model_missing_updates"
        | "model_updates_too_rapid"
        | "model_updates_infrequent"
        | "model_updates_delayed"
        | "model_coordination"
        | "model_degradation" => "model",
        _ => "hot",
    }
}

const FLAG_NAMES: [&str; 10] = [
    "missing",
    "zeroed",
    "overflow",
    "corrupt",
    "out_of_order",
    "too_rapid",
    "infrequent",
    "delayed",
    "coordination",
    "degradation",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct ScoreOptions {
    /// Exclude the interval-EWMA settling time after `missing` injections
    /// from false positives (needed only for hot-path.md revision 1).
    pub missing_settle: bool,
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
fn settle_ns(
    hazard: &str,
    start: i64,
    end: i64,
    e: i64,
    params: &serde_json::Value,
    opts: ScoreOptions,
) -> i64 {
    if e <= 0 {
        return 0;
    }
    let mut excess = match hazard {
        "missing" if opts.missing_settle => (end - start) as f64 / e as f64 / 8.0,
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

/// The narrowest event in `evs` whose window (plus grace) overlaps `[t0, t1]`.
fn covering<'a>(evs: Option<&Vec<Ev<'a>>>, t0: i64, t1: i64, grace: i64) -> Option<&'a str> {
    evs.into_iter()
        .flatten()
        .filter(|e| t1 >= e.start && t0 <= e.end.saturating_add(grace))
        .min_by_key(|e| e.end - e.start)
        .map(|e| e.kind)
}

pub fn score(truth: &[TruthRecord], output: &[OutputRecord]) -> ScoreReport {
    score_with(truth, output, ScoreOptions::default())
}

struct Ev<'a> {
    kind: &'a str,
    start: i64,
    end: i64,
}

pub fn score_with(
    truth: &[TruthRecord],
    output: &[OutputRecord],
    opts: ScoreOptions,
) -> ScoreReport {
    let mut scenario = String::new();
    let mut seed = 0;
    let mut interval: HashMap<SeriesId, i64> = HashMap::new();
    let mut zone_of: HashMap<SeriesId, &str> = HashMap::new();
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
                zone,
                ..
            } => {
                interval.insert(*series, *expected_interval_ns);
                zone_of.insert(*series, zone.as_str());
            }
            _ => {}
        }
    }
    let e_of = |s: &SeriesId| interval.get(s).copied().unwrap_or(10_000_000_000);
    let mut injs = Vec::new();
    // Benign events: per-series, per-zone and global.
    let mut ev_series: HashMap<SeriesId, Vec<Ev>> = HashMap::new();
    let mut ev_zone: HashMap<&str, Vec<Ev>> = HashMap::new();
    let mut ev_global: Vec<Ev> = Vec::new();
    let mut ev_counts: BTreeMap<String, u64> = BTreeMap::new();
    for r in truth {
        match r {
            TruthRecord::Injection {
                hazard,
                series,
                start_ns,
                end_ns,
                params,
                ..
            } => {
                let e = series.iter().map(e_of).max().unwrap_or(0);
                let window_end = end_ns.saturating_add(3 * e);
                let fp_end = window_end
                    .saturating_add(settle_ns(hazard, *start_ns, *end_ns, e, params, opts));
                injs.push(Inj {
                    hazard,
                    series,
                    start: *start_ns,
                    window_end,
                    fp_end,
                });
            }
            TruthRecord::Event {
                event,
                series,
                start_ns,
                end_ns,
                params,
                ..
            } => {
                *ev_counts.entry(event.clone()).or_default() += 1;
                if series.is_empty() {
                    let ev = Ev {
                        kind: event,
                        start: *start_ns,
                        end: *end_ns,
                    };
                    match params.get("zone").and_then(|z| z.as_str()) {
                        Some(z) => ev_zone.entry(z).or_default().push(ev),
                        None => ev_global.push(ev),
                    }
                } else {
                    for s in series {
                        ev_series.entry(*s).or_default().push(Ev {
                            kind: event,
                            start: *start_ns,
                            end: *end_ns,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    // Active injection windows per series.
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
    let mut events: BTreeMap<String, EventScore> = ev_counts
        .iter()
        .map(|(k, n)| {
            (
                k.clone(),
                EventScore {
                    events: *n,
                    samples: 0,
                    flagged_samples: 0,
                    rate: 0.0,
                    flags: BTreeMap::new(),
                },
            )
        })
        .collect();
    let mut none = EventScore {
        events: 0,
        samples: 0,
        flagged_samples: 0,
        rate: 0.0,
        flags: BTreeMap::new(),
    };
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
        let hazard_flags = v.flags & flags::HAZARD_MASK;
        if hazard_flags != 0 {
            by_series.entry(s).or_default().push(k);
        }
        if active {
            continue;
        }
        clean += n;
        if hazard_flags != 0 {
            flagged += n;
        }
        if ev_counts.is_empty() {
            continue;
        }
        // Attribute to the narrowest benign event covering this sample.
        let grace = 3 * e_of(&s);
        let zone = zone_of.get(&s).copied().unwrap_or("");
        let covering = |evs| covering(evs, t0, t1, grace);
        // Series-specific events first, then zone-wide, then global.
        let kind = covering(ev_series.get(&s))
            .or_else(|| covering(ev_zone.get(zone)))
            .or_else(|| covering(Some(&ev_global)));
        let add = |es: &mut EventScore| {
            es.samples += n;
            if hazard_flags != 0 {
                es.flagged_samples += n;
                for (b, name) in FLAG_NAMES.iter().enumerate() {
                    if hazard_flags & (1 << b) != 0 {
                        *es.flags.entry(name.to_string()).or_default() += n;
                    }
                }
            }
        };
        match kind.and_then(|k| events.get_mut(k)) {
            Some(es) => add(es),
            None => add(&mut none),
        }
    }
    if !ev_counts.is_empty() {
        events.insert("none".into(), none);
        for es in events.values_mut() {
            es.rate = if es.samples > 0 {
                es.flagged_samples as f64 / es.samples as f64
            } else {
                0.0
            };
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
        events,
    }
}

/// Grace after a control injection's end in which a verdict still counts
/// (docs/spec/control-filter.md, "Scoring").
pub const CONTROL_GRACE_NS: i64 = 30_000_000_000;

/// Score of the control filter's verdicts (`control.jsonl`) against truth.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ControlScore {
    pub scenario: String,
    pub seed: u64,
    /// Control-path injections only.
    pub hazards: BTreeMap<String, HazardScore>,
    pub verdicts: u64,
    /// Verdicts whose target has no injection (any path) active.
    pub clean_verdicts: u64,
    /// Of those, verdicts carrying any control flag.
    pub flagged_clean: u64,
    pub flagged_clean_by_hazard: BTreeMap<String, u64>,
    /// Flagged clean verdicts by `controller/action`.
    pub flagged_clean_by_action: BTreeMap<String, u64>,
    pub decisions: BTreeMap<String, u64>,
    /// Injections of other paths (model scenarios) whose target received
    /// any control flag in their window: (flagged, injections).
    pub other_paths_flagged: BTreeMap<String, (u64, u64)>,
}

/// Score control verdicts. An injection is detected when a verdict for its
/// target (`params.target`) carries the hazard's flag between its start and
/// its end plus [`CONTROL_GRACE_NS`]. False positives: flagged verdicts on
/// targets with no injection of any kind active, over all such verdicts.
pub fn score_control(truth: &[TruthRecord], verdicts: &[ControlVerdict]) -> ControlScore {
    struct Inj<'a> {
        hazard: &'a str,
        target: &'a str,
        start: i64,
        end: i64,
    }
    let mut out = ControlScore::default();
    let mut injs = Vec::new();
    for r in truth {
        match r {
            TruthRecord::Meta { scenario, seed, .. } => {
                out.scenario = scenario.clone();
                out.seed = *seed;
            }
            TruthRecord::Injection {
                hazard,
                start_ns,
                end_ns,
                params,
                ..
            } => {
                if let Some(t) = params.get("target").and_then(|t| t.as_str()) {
                    injs.push(Inj {
                        hazard,
                        target: t,
                        start: *start_ns,
                        end: end_ns.saturating_add(CONTROL_GRACE_NS),
                    });
                }
            }
            _ => {}
        }
    }
    for v in verdicts {
        out.verdicts += 1;
        let d = serde_json::to_value(v.decision).unwrap_or_default();
        *out.decisions
            .entry(d.as_str().unwrap_or("?").to_string())
            .or_default() += 1;
        let covered = injs
            .iter()
            .any(|i| i.target == v.target && v.at_ns >= i.start && v.at_ns <= i.end);
        if covered {
            continue;
        }
        out.clean_verdicts += 1;
        if v.flags & control_flags::MASK != 0 {
            out.flagged_clean += 1;
            for n in control_flags::names(v.flags) {
                *out.flagged_clean_by_hazard.entry(n).or_default() += 1;
            }
            *out.flagged_clean_by_action
                .entry(format!("{}/{}", v.controller, v.action))
                .or_default() += 1;
        }
    }
    let mut per: BTreeMap<String, (u64, u64, Vec<i64>)> = BTreeMap::new();
    for i in &injs {
        let first = |bit: u16| {
            verdicts
                .iter()
                .filter(|v| {
                    v.target == i.target
                        && v.flags & bit != 0
                        && v.at_ns >= i.start
                        && v.at_ns <= i.end
                })
                .map(|v| v.at_ns)
                .min()
        };
        if hazard_path(i.hazard) != "control" {
            let e = out
                .other_paths_flagged
                .entry(i.hazard.to_string())
                .or_default();
            e.1 += 1;
            if first(control_flags::MASK).is_some() {
                e.0 += 1;
            }
            continue;
        }
        let e = per.entry(i.hazard.to_string()).or_default();
        e.0 += 1;
        if let Some(t) = control_flags::for_hazard(i.hazard).and_then(first) {
            e.1 += 1;
            e.2.push((t - i.start) / 1_000_000);
        }
    }
    out.hazards = per
        .into_iter()
        .map(|(h, (n, d, mut ttd))| {
            ttd.sort_unstable();
            (
                h,
                HazardScore {
                    injections: n,
                    detected: d,
                    detection_rate: if n > 0 { d as f64 / n as f64 } else { 0.0 },
                    ttd_ms_p50: (!ttd.is_empty()).then(|| ttd[(ttd.len() - 1) / 2]),
                    ttd_ms_max: ttd.last().copied(),
                    path: Some("control".into()),
                },
            )
        })
        .collect();
    out
}

/// Score of the model filter's verdicts (`model.jsonl`) against truth.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct ModelScore {
    pub scenario: String,
    pub seed: u64,
    /// Model-path injections only, keyed by injection hazard.
    pub hazards: BTreeMap<String, HazardScore>,
    pub verdicts: u64,
    /// Verdicts whose target has no injection active (any path, by
    /// `params.target`, or a sensor injection on a series of the target's
    /// component and zone).
    pub clean_verdicts: u64,
    /// Of those, verdicts carrying any model flag.
    pub flagged_clean: u64,
    pub flagged_clean_by_hazard: BTreeMap<String, u64>,
    /// Flagged clean verdicts by `controller/action`.
    pub flagged_clean_by_action: BTreeMap<String, u64>,
    /// Injections of the control path whose target received any model flag
    /// in their window: (flagged, injections).
    pub other_paths_flagged: BTreeMap<String, (u64, u64)>,
}

/// Score model verdicts (docs/spec/model-filter.md, "Scoring"). An
/// injection is detected when a verdict for its target carries its model
/// flag ([`model_flags::for_hazard`]) between its start and its end plus
/// [`CONTROL_GRACE_NS`]. False positives: flagged verdicts on targets with
/// no injection active, where a sensor injection on any series of the
/// target's component and zone also counts as active.
pub fn score_model(truth: &[TruthRecord], verdicts: &[ModelVerdict]) -> ModelScore {
    struct Inj<'a> {
        hazard: &'a str,
        target: Option<&'a str>,
        places: Vec<String>,
        start: i64,
        end: i64,
    }
    let mut out = ModelScore::default();
    let mut place: HashMap<SeriesId, String> = HashMap::new();
    for r in truth {
        if let TruthRecord::Series {
            series,
            component,
            zone,
            ..
        } = r
        {
            place.insert(*series, format!("{component}.{zone}"));
        }
    }
    let mut injs = Vec::new();
    for r in truth {
        match r {
            TruthRecord::Meta { scenario, seed, .. } => {
                out.scenario = scenario.clone();
                out.seed = *seed;
            }
            TruthRecord::Injection {
                hazard,
                series,
                start_ns,
                end_ns,
                params,
                ..
            } => {
                let sensor = !matches!(hazard_path(hazard), "control" | "model");
                let mut places: Vec<String> = if sensor {
                    series
                        .iter()
                        .filter_map(|s| place.get(s).cloned())
                        .collect()
                } else {
                    Vec::new()
                };
                places.sort();
                places.dedup();
                injs.push(Inj {
                    hazard,
                    target: params.get("target").and_then(|t| t.as_str()),
                    places,
                    start: *start_ns,
                    end: end_ns.saturating_add(CONTROL_GRACE_NS),
                });
            }
            _ => {}
        }
    }
    for v in verdicts {
        out.verdicts += 1;
        let covered = injs.iter().any(|i| {
            v.at_ns >= i.start
                && v.at_ns <= i.end
                && (i.target == Some(v.target.as_str()) || i.places.contains(&v.target))
        });
        if covered {
            continue;
        }
        out.clean_verdicts += 1;
        if v.flags & model_flags::MASK != 0 {
            out.flagged_clean += 1;
            for n in model_flags::names(v.flags) {
                *out.flagged_clean_by_hazard.entry(n).or_default() += 1;
            }
            *out.flagged_clean_by_action
                .entry(format!("{}/{}", v.controller, v.action))
                .or_default() += 1;
        }
    }
    let mut per: BTreeMap<String, (u64, u64, Vec<i64>)> = BTreeMap::new();
    for i in &injs {
        let Some(target) = i.target else { continue };
        let first = |bit: u8| {
            verdicts
                .iter()
                .filter(|v| {
                    v.target == target
                        && v.flags & bit != 0
                        && v.at_ns >= i.start
                        && v.at_ns <= i.end
                })
                .map(|v| v.at_ns)
                .min()
        };
        match hazard_path(i.hazard) {
            "model" => {
                let e = per.entry(i.hazard.to_string()).or_default();
                e.0 += 1;
                if let Some(t) = model_flags::for_hazard(i.hazard).and_then(first) {
                    e.1 += 1;
                    e.2.push((t - i.start).max(0) / 1_000_000);
                }
            }
            "control" => {
                let e = out
                    .other_paths_flagged
                    .entry(i.hazard.to_string())
                    .or_default();
                e.1 += 1;
                if first(model_flags::MASK).is_some() {
                    e.0 += 1;
                }
            }
            _ => {}
        }
    }
    out.hazards = per
        .into_iter()
        .map(|(h, (n, d, mut ttd))| {
            ttd.sort_unstable();
            (
                h,
                HazardScore {
                    injections: n,
                    detected: d,
                    detection_rate: if n > 0 { d as f64 / n as f64 } else { 0.0 },
                    ttd_ms_p50: (!ttd.is_empty()).then(|| ttd[(ttd.len() - 1) / 2]),
                    ttd_ms_max: ttd.last().copied(),
                    path: Some("model".into()),
                },
            )
        })
        .collect();
    out
}
