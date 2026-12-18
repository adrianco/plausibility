//! End-to-end checks of the simulator: determinism, speed, and that every
//! scenario is well-formed and scores as expected under the non-normative
//! flag oracle (zero false positives; every hot-path hazard detected).

use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord, read_records};
use plausibility_sim::{Scenario, oracle, run, score};
use std::path::PathBuf;
use std::time::Instant;

fn scenarios_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scenarios")
}

fn load(name: &str) -> Scenario {
    Scenario::load(scenarios_dir().join(format!("{name}.toml"))).unwrap()
}

fn generate(sc: &Scenario, seed: u64) -> (Vec<u8>, Vec<u8>) {
    let mut input = Vec::new();
    let mut truth = Vec::new();
    run(sc, seed, &mut input, &mut truth).unwrap();
    (input, truth)
}

#[test]
fn deterministic_byte_identical() {
    for name in [
        "zone-failure-retry-storm",
        "single-degradation",
        "stale-dashboard",
        "messy-clean",
    ] {
        let sc = load(name);
        let a = generate(&sc, 7);
        let b = generate(&sc, 7);
        assert!(a.0 == b.0, "{name}: input.jsonl differs between runs");
        assert!(a.1 == b.1, "{name}: truth.jsonl differs between runs");
        let c = generate(&sc, 8);
        assert!(a.0 != c.0, "{name}: different seeds should differ");
    }
}

#[test]
fn faster_than_real_time() {
    let sc = load("clean-run");
    let t0 = Instant::now();
    let (input, _) = generate(&sc, 1);
    let wall = t0.elapsed().as_secs_f64();
    let speed = sc.duration_s / wall;
    eprintln!(
        "clean-run: {:.0} simulated s in {wall:.3} s wall = {speed:.0} sim s per wall s ({} bytes)",
        sc.duration_s,
        input.len()
    );
    assert!(speed > 10.0, "simulator slower than 10x real time: {speed}");
}

#[test]
fn every_scenario_scores_as_expected_under_oracle() {
    let mut files: Vec<PathBuf> = std::fs::read_dir(scenarios_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 26, "expected 26 scenarios");
    for f in files {
        let sc = Scenario::load(&f).unwrap();
        let (input, truth) = generate(&sc, 1);
        let input: Vec<InputRecord> = read_records(&input[..]).collect::<Result<_, _>>().unwrap();
        let truth: Vec<TruthRecord> = read_records(&truth[..]).collect::<Result<_, _>>().unwrap();
        // Arrival order is non-decreasing; the config line comes first.
        assert!(matches!(input[0], InputRecord::Config(_)));
        assert!(matches!(input.last(), Some(InputRecord::Flush)));
        let mut last = i64::MIN;
        for r in &input {
            let t = match r {
                InputRecord::Sample(s) => s.arrival_ns,
                InputRecord::Tick { now_ns } => *now_ns,
                _ => continue,
            };
            assert!(t >= last, "{}: arrival order violated", sc.name);
            last = t;
        }
        let out: Vec<OutputRecord> = oracle::run(&input);
        let rep = score::score(&truth, &out);
        eprintln!(
            "{}: fp {}/{} {:?}",
            sc.name,
            rep.false_positive.flagged_samples,
            rep.false_positive.clean_samples,
            rep.hazards
                .iter()
                .map(|(h, v)| format!("{h} {}/{}", v.detected, v.injections))
                .collect::<Vec<_>>()
        );
        if !rep.events.is_empty() {
            // Benign mess (revision 6: epochs and retire): the only honest
            // flag left is MISSING across a process restart gap, which the
            // cold path explains from deploy events.
            for (k, e) in &rep.events {
                let allowed = k == "process_restart" && e.flags.keys().all(|f| f == "missing");
                assert!(
                    allowed || e.flagged_samples == 0,
                    "{}: event {k} flagged {:?}",
                    sc.name,
                    e.flags
                );
            }
        } else {
            assert_eq!(
                rep.false_positive.flagged_samples, 0,
                "{}: false positives under the oracle",
                sc.name
            );
        }
        // single-corrupt-redundant injects the cold part of hazard 4
        // (within bounds, visible only against a redundant measure); the
        // cold path (plausibility-memory) scores it.
        // never-appears (issue #1) injects series that never report: no
        // hot path can flag them; the generated absent() rules do.
        let cold_only = sc.name == "single-corrupt-redundant" || sc.name == "never-appears";
        for (h, v) in &rep.hazards {
            if score::hazard_path(h) == "hot" && !cold_only {
                assert_eq!(
                    v.detected, v.injections,
                    "{}: hot hazard {h} not always detected",
                    sc.name
                );
            }
        }
        if sc.name.starts_with("single-") {
            let h = sc
                .name
                .trim_start_matches("single-")
                .trim_end_matches("-redundant");
            assert!(
                rep.hazards.get(h).is_some_and(|v| v.injections >= 4),
                "{}: needs several injections",
                sc.name
            );
        }
        if sc.name == "zone-failure-retry-storm" {
            // The storm must push some series beyond 16x its budget in one window.
            let mut counts = std::collections::HashMap::new();
            let mut max_ratio = 0.0f64;
            let InputRecord::Config(table) = &input[0] else {
                unreachable!()
            };
            for r in &input {
                if let InputRecord::Sample(s) = r {
                    let c = counts
                        .entry((s.series, s.arrival_ns / 1_000_000_000))
                        .or_insert(0u32);
                    *c += 1;
                    let budget = table.config_for_class(s.series, s.class).budget;
                    max_ratio = max_ratio.max(f64::from(*c) / f64::from(budget));
                }
            }
            assert!(
                max_ratio > 16.0,
                "retry storm reached only {max_ratio}x budget"
            );
        }
    }
}

/// The held-out incident scenarios (`scenarios/incidents/`, outside the
/// golden corpus) load, simulate, and name their public source.
#[test]
fn incident_scenarios_are_well_formed() {
    let dir = scenarios_dir().join("incidents");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    assert_eq!(
        files.len(),
        10,
        "expected 10 incident scenarios (6 tuning, 4 held out)"
    );
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(
            text.contains("# Source: https://"),
            "{}: no source URL in the header",
            f.display()
        );
        let sc = Scenario::load(&f).unwrap();
        let (input, truth) = generate(&sc, 1);
        let truth: Vec<TruthRecord> = read_records(&truth[..]).collect::<Result<_, _>>().unwrap();
        assert!(!input.is_empty());
        assert!(
            truth
                .iter()
                .any(|r| matches!(r, TruthRecord::Injection { .. })),
            "{}: no truth injections",
            f.display()
        );
    }
}
