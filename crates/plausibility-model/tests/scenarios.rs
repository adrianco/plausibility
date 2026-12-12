//! The model filter on simulated runs (hot and cold path upstream, seed 1).

use plausibility_control::contract;
use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord, model_flags, read_records};
use plausibility_memory::closed_loop::{self, LoopOptions};
use plausibility_model::{ModelConfig, simrun};
use plausibility_sim::{Scenario, score};
use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn simulate(name: &str, seed: u64) -> (Vec<TruthRecord>, Vec<OutputRecord>) {
    let sc = Scenario::load(root().join("scenarios").join(format!("{name}.toml"))).unwrap();
    let (mut ib, mut tb) = (Vec::new(), Vec::new());
    plausibility_sim::run(&sc, seed, &mut ib, &mut tb).unwrap();
    let input: Vec<InputRecord> = read_records(&ib[..]).collect::<Result<_, _>>().unwrap();
    let truth: Vec<TruthRecord> = read_records(&tb[..]).collect::<Result<_, _>>().unwrap();
    let output = closed_loop::run(&input, &truth, LoopOptions::default())
        .unwrap()
        .0;
    (truth, output)
}

fn contracts() -> Vec<contract::Contract> {
    contract::load_dir(&root().join("contracts/sim")).unwrap()
}

/// Criterion 26: the AI SRE agent's expected fall in API latency after
/// scaling out the wrong component does not appear.
#[test]
fn wrong_bottleneck_is_a_model_mismatch() {
    let (truth, output) = simulate("wrong-bottleneck", 1);
    let r = simrun::run(contracts(), &truth, &output, ModelConfig::default());
    let s = score::score_model(&truth, &r.model);
    let h = &s.hazards["wrong_bottleneck"];
    assert_eq!((h.detected, h.injections), (1, 1), "{s:?}");
    let v = r
        .model
        .iter()
        .find(|v| v.flags & model_flags::MISMATCH != 0)
        .unwrap();
    assert_eq!(v.target, "fraud.b");
    let e = v.expected.as_ref().unwrap();
    assert_eq!(
        (e.signal.as_str(), e.zone.as_str()),
        ("api.latency_ms", "b")
    );
    assert!(v.energy.unwrap() >= 0.25);
    assert_eq!(s.flagged_clean, 0);
}

/// The model filter runs the control filter unchanged: its control verdicts
/// equal `plausibility-control`'s (receipts aside, which carry wall-clock
/// time and a per-process key).
#[test]
fn control_verdicts_are_unchanged() {
    let (truth, output) = simulate("stale-runbook", 1);
    let r = simrun::run(contracts(), &truth, &output, ModelConfig::default());
    let c = plausibility_control::simrun::run(contracts(), &truth, &output);
    let strip = |v: &[plausibility_corpus::ControlVerdict]| {
        v.iter()
            .cloned()
            .map(|mut v| {
                v.receipt = None;
                v
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(&r.control), strip(&c));
    let s = score::score_model(&truth, &r.model);
    assert_eq!(s.hazards["stale_runbook"].detected, 1, "{s:?}");
}

/// Each of the six model hazards scripted in `model-hazards` is flagged on
/// its target (a best case: the scenario was written from the checks).
#[test]
fn model_hazards_scenario() {
    let (truth, output) = simulate("model-hazards", 1);
    let r = simrun::run(contracts(), &truth, &output, ModelConfig::default());
    let s = score::score_model(&truth, &r.model);
    for h in [
        "model_missing_inputs",
        "model_updates_delayed",
        "model_coordination",
        "model_degradation",
        "model_updates_too_rapid",
        "model_updates_infrequent",
    ] {
        let x = &s.hazards[h];
        assert_eq!((x.detected, x.injections), (1, 1), "{h}: {s:?}");
    }
    assert_eq!(s.flagged_clean, 0, "{s:?}");
}
