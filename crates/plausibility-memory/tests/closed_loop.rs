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
