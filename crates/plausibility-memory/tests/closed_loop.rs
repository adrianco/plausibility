//! Criterion 17 (fail-open with the cold path down) and end-to-end checks
//! of the closed loop on simulator scenarios.

use plausibility_corpus::output::flags;
use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord, read_records};
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_sim::{Scenario, score};
use std::path::PathBuf;

const SEC: i64 = 1_000_000_000;

fn simulate(name: &str, seed: u64) -> (Vec<InputRecord>, Vec<TruthRecord>) {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../scenarios/{name}.toml"));
    let sc = Scenario::load(path).unwrap();
    let (mut i, mut t) = (Vec::new(), Vec::new());
    plausibility_sim::run(&sc, seed, &mut i, &mut t).unwrap();
    (
        read_records(&i[..]).collect::<Result<_, _>>().unwrap(),
        read_records(&t[..]).collect::<Result<_, _>>().unwrap(),
    )
}

fn time(r: &OutputRecord) -> i64 {
    match r {
        OutputRecord::Sample { arrival_ns, .. } => *arrival_ns,
        OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
        OutputRecord::Missing { deadline_ns, .. } => *deadline_ns,
    }
}

fn flags_of(r: &OutputRecord) -> u16 {
    match r {
        OutputRecord::Sample { verdict, .. }
        | OutputRecord::Run { verdict, .. }
        | OutputRecord::Summary { verdict, .. }
        | OutputRecord::Missing { verdict, .. } => verdict.flags,
    }
}

fn accounted(out: &[OutputRecord]) -> u64 {
    out.iter()
        .map(|r| match r {
            OutputRecord::Sample { verdict, .. }
            | OutputRecord::Run { verdict, .. }
            | OutputRecord::Summary { verdict, .. } => 1 + u64::from(verdict.suppressed),
            OutputRecord::Missing { .. } => 0,
        })
        .sum()
}

/// Criterion 17: with the cold path down, the hot path keeps running, keeps
/// its own flags, loses no sample, and marks the cold hazards (2, 4, 9 and
/// 10) `UNCHECKED` once the last published results expire. Nothing in the
/// hot path was added for this: it is hot-path.md section 8 (cold_enabled
/// plus cold_valid_until_ns).
#[test]
fn cold_path_down_fails_open() {
    let (input, truth) = simulate("single-missing", 1);
    let samples = input
        .iter()
        .filter(|r| matches!(r, InputRecord::Sample(_)))
        .count() as u64;
    let down = 700 * SEC;
    let opts = LoopOptions {
        cold_down_at_ns: Some(down),
        ..LoopOptions::default()
    };
    let validity = opts.cold.validity_ns;
    let (out, replay, lp) = closed_loop::run(&input, &truth, opts).unwrap();

    // No sample lost.
    assert_eq!(accounted(&out), samples);
    // No table after the cold path went down.
    let last_table = replay
        .iter()
        .filter_map(|r| match r {
            InputRecord::Config(t) => Some(t.threshold_version),
            _ => None,
        })
        .count();
    assert_eq!(last_table as u64, lp.stats.tables_published + 1);

    let up: Vec<&OutputRecord> = out
        .iter()
        .filter(|r| (60 * SEC..down).contains(&time(r)))
        .collect();
    let after: Vec<&OutputRecord> = out
        .iter()
        .filter(|r| time(r) >= down + validity + SEC)
        .collect();
    assert!(!up.is_empty() && !after.is_empty());
    // Up: every series is judged (no UNCHECKED once warmed up).
    let unchecked_up = up
        .iter()
        .filter(|r| flags_of(r) & flags::UNCHECKED != 0)
        .count();
    assert_eq!(unchecked_up, 0, "UNCHECKED while the cold path is up");
    // Down: every record says the cold checks were not done.
    assert!(after.iter().all(|r| flags_of(r) & flags::UNCHECKED != 0));
    // And the hot path still detects its own hazards after the outage.
    let rep = score::score(&truth, &out);
    assert_eq!(
        rep.hazards["missing"].detected,
        rep.hazards["missing"].injections
    );
    let late_missing = after
        .iter()
        .filter(|r| flags_of(r) & flags::MISSING != 0)
        .count();
    assert!(late_missing > 0);

    // Hazard 10 (M6): while up, the cold path raises DEGRADATION on the
    // drifting series; once it is down, nothing says DEGRADATION any more
    // (no stale verdict outlives its validity) and every record, the
    // degrading series included, says UNCHECKED instead.
    let (input, truth) = simulate("single-degradation", 1);
    let samples = input
        .iter()
        .filter(|r| matches!(r, InputRecord::Sample(_)))
        .count() as u64;
    let down = 2000 * SEC;
    let opts = LoopOptions {
        cold_down_at_ns: Some(down),
        ..LoopOptions::default()
    };
    let validity = opts.cold.validity_ns;
    let (out, _, _) = closed_loop::run(&input, &truth, opts).unwrap();
    assert_eq!(accounted(&out), samples);
    let degraded_up = out
        .iter()
        .filter(|r| time(r) < down && flags_of(r) & flags::DEGRADATION != 0)
        .count();
    assert!(
        degraded_up > 0,
        "hazard 10 detected while the cold path is up"
    );
    let after: Vec<&OutputRecord> = out
        .iter()
        .filter(|r| time(r) >= down + validity + SEC)
        .collect();
    assert!(!after.is_empty());
    assert!(
        after
            .iter()
            .all(|r| flags_of(r) & flags::UNCHECKED != 0 && flags_of(r) & flags::DEGRADATION == 0)
    );
    // The injections still running after the outage are reported unchecked.
    let degrading: std::collections::HashSet<u64> = truth
        .iter()
        .filter_map(|r| match r {
            TruthRecord::Injection { series, end_ns, .. } if *end_ns > down + validity => {
                Some(series.iter().map(|s| s.0).collect::<Vec<_>>())
            }
            _ => None,
        })
        .flatten()
        .collect();
    assert!(!degrading.is_empty());
    assert!(
        after
            .iter()
            .filter(|r| degrading.contains(&r.series().0))
            .count()
            > 0
    );
}

/// Criterion 18: canaries alone catch a degrading telemetry path, with no
/// learned baseline (drift and state memory off), and flag the canary's
/// whole path, not just the canary.
#[test]
fn canaries_catch_pipeline_degradation() {
    let (input, truth) = simulate("pipeline-degradation", 1);
    let mut opts = LoopOptions::default();
    opts.cold.h10.check_drift = false;
    opts.cold.h10.check_state = false;
    let hot = score::score(&truth, &plausibility_difftest::run(&input));
    assert_eq!(hot.hazards["degradation"].detected, 0);
    let (out, _, lp) = closed_loop::run(&input, &truth, opts).unwrap();
    let rep = score::score(&truth, &out);
    assert_eq!(rep.hazards["degradation"].detected, 1, "{:?}", rep.hazards);
    assert_eq!(rep.false_positive.flagged_samples, 0);
    let st = &lp.cold.h10.stats;
    assert!(st.path_flags > 0, "{st:?}");
    // Failures are on zone b's canary only.
    let canary_b: Vec<u64> = truth
        .iter()
        .filter_map(|r| match r {
            TruthRecord::Series {
                series, name, zone, ..
            } if name == "canary.value" && zone == "b" => Some(series.0),
            _ => None,
        })
        .collect();
    assert!(!lp.cold.h10.canary_events.is_empty());
    assert!(
        lp.cold
            .h10
            .canary_events
            .iter()
            .all(|e| canary_b.contains(&e.series))
    );
    // The path flag reaches series other than the canary.
    let flagged: std::collections::HashSet<u64> = out
        .iter()
        .filter(|r| flags_of(r) & flags::DEGRADATION != 0)
        .map(|r| r.series().0)
        .collect();
    assert!(flagged.len() > 10, "{} series flagged", flagged.len());
}

/// Criterion 19: hazard 10 in slow-leak and single-degradation from
/// learned baselines and drift (seed 1; 5 seeds in the assessment), and no
/// false positive from drift on the clean run.
#[test]
fn drift_detects_degradation() {
    for (name, min) in [("slow-leak", 3), ("single-degradation", 4)] {
        let (input, truth) = simulate(name, 1);
        let (out, _, lp) = closed_loop::run(&input, &truth, LoopOptions::default()).unwrap();
        let rep = score::score(&truth, &out);
        assert!(
            rep.hazards["degradation"].detected >= min,
            "{name}: {:?}",
            rep.hazards["degradation"]
        );
        assert!(
            rep.false_positive.rate < 1e-3,
            "{name}: {:?}",
            rep.false_positive
        );
        // Every baseline in use was admitted through the proof gate.
        assert!(!lp.cold.h10.baselines.is_empty());
        assert!(
            lp.cold
                .h10
                .baselines
                .iter()
                .all(|b| b.commitment.len() == 64)
        );
    }
    let (input, truth) = simulate("clean-run", 1);
    let (out, _, _) = closed_loop::run(&input, &truth, LoopOptions::default()).unwrap();
    let rep = score::score(&truth, &out);
    assert_eq!(rep.false_positive.flagged_samples, 0);
}

/// Criterion 20: operator feedback is recorded (sona trajectories, causal
/// edges) and moves the dismissed or confirmed series' drift threshold
/// within bounds; dismissing a drifting series' flags delays them.
#[test]
fn operator_feedback_adjusts_within_bounds() {
    use plausibility_memory::closed_loop::ClosedLoop;
    use plausibility_memory::traits::Judgement;
    let (input, truth) = simulate("single-degradation", 1);
    // The value-drift injection's series.
    let target = truth
        .iter()
        .find_map(|r| match r {
            TruthRecord::Injection { series, params, .. }
                if params.get("value_drift").is_some() =>
            {
                Some(series[0].0)
            }
            _ => None,
        })
        .unwrap();
    let flagged_after = |dismiss: usize, confirm_other: Option<u64>| {
        let cap = plausibility_difftest::capacity_for(&input);
        let mut lp = ClosedLoop::new(&truth, cap, LoopOptions::default());
        let mut sink = (Vec::new(), Vec::new());
        let at = 300 * SEC;
        let mut done = false;
        for r in &input {
            if !done && matches!(r, InputRecord::Sample(s) if s.arrival_ns >= at) {
                done = true;
                for i in 0..dismiss {
                    lp.cold.feedback(
                        target,
                        flags::DEGRADATION,
                        Judgement::Dismiss,
                        at + i as i64,
                    );
                }
                if let Some(o) = confirm_other {
                    for i in 0..10 {
                        lp.cold
                            .feedback(o, flags::DEGRADATION, Judgement::Confirm, at + i);
                    }
                }
            }
            lp.step(r, &mut sink).unwrap();
        }
        lp.finish();
        let first = sink
            .0
            .iter()
            .filter(|r| r.series().0 == target && flags_of(r) & flags::DEGRADATION != 0)
            .map(time)
            .min();
        (first, lp)
    };
    let (base_first, base) = flagged_after(0, None);
    assert_eq!(base.cold.drift_h(target), 10.0);
    let (late_first, lp) = flagged_after(10, Some(1));
    // Ten dismissals: penalty capped at 1, so h is doubled and no more.
    assert_eq!(lp.cold.drift_h(target), 20.0);
    assert_eq!(
        lp.cold.drift_h(1),
        5.0,
        "confirmations: h halved and no less"
    );
    let fb = &lp.cold.h10.feedback;
    assert_eq!(fb.records, 20);
    assert_eq!(fb.trajectories(), 20);
    assert_eq!(fb.edges(), 20);
    // The drift is still found, later.
    let (b, l) = (base_first.unwrap(), late_first.unwrap());
    assert!(l > b, "dismissed: first flag at {l}, baseline {b}");
}

/// The cold path finds hazards 2, 4 (cold part) and 9 in their scenarios
/// with no false positives there (seed 1; more seeds in the assessment).
#[test]
fn cold_hazards_detected() {
    for (name, hazard, min) in [
        ("single-zeroed", "zeroed", 4),
        ("single-coordination", "coordination", 4),
        ("single-corrupt-redundant", "corrupt", 4),
    ] {
        let (input, truth) = simulate(name, 1);
        let hot = score::score(&truth, &plausibility_difftest::run(&input));
        assert_eq!(hot.hazards[hazard].detected, 0, "{name}: hot path alone");
        let (out, _, _) = closed_loop::run(&input, &truth, LoopOptions::default()).unwrap();
        let rep = score::score(&truth, &out);
        assert!(
            rep.hazards[hazard].detected >= min,
            "{name}: {:?}",
            rep.hazards[hazard]
        );
        assert!(
            rep.false_positive.rate < 1e-3,
            "{name}: {:?}",
            rep.false_positive
        );
    }
}

/// Restart gaps in messy-clean: the deploy policy removes most MISSING
/// flags, and every one left is explained by its deploy event.
#[test]
fn restart_gaps_explained() {
    let (input, truth) = simulate("messy-clean", 1);
    let hot = score::score(&truth, &plausibility_difftest::run(&input));
    let (out, _, lp) = closed_loop::run(&input, &truth, LoopOptions::default()).unwrap();
    let rep = score::score(&truth, &out);
    assert!(rep.false_positive.flagged_samples * 2 < hot.false_positive.flagged_samples);
    assert_eq!(
        lp.cold.stats.gaps_overdue + lp.cold.stats.gaps_unexpected,
        0
    );
    assert_eq!(
        lp.cold.stats.gaps_explained,
        rep.false_positive.flagged_samples
    );
}
