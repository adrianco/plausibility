//! Simulator integration: the control filter and the model filter side by
//! side over a simulated run. Every action of a real controller (never the
//! `chaos` injector) goes through the control filter at its time, exactly as
//! `plausibility_control::simrun::run` does, and then to the model filter
//! with the control verdict; the observability filter's records up to that
//! time are the signal state of both.

use crate::contradiction::SheafContradiction;
use crate::filter::{ModelConfig, ModelFilter};
use crate::learn::SonaLearner;
use crate::traits::EffectLearner;
use plausibility_control::contract::Contract;
use plausibility_control::filter::{Call, ControlFilter, FilterConfig};
use plausibility_control::gate::{KernelEvidence, McpGate};
use plausibility_control::simrun::sim_epoch_ns;
use plausibility_corpus::{ControlVerdict, EffectOrigin, ModelVerdict, OutputRecord, TruthRecord};
use serde_json::Value;

const SEC: i64 = 1_000_000_000;

fn record_time(r: &OutputRecord) -> i64 {
    match r {
        OutputRecord::Sample { arrival_ns, .. } => *arrival_ns,
        OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
        OutputRecord::Missing { deadline_ns, .. } => *deadline_ns,
    }
}

/// What a run produced.
pub struct RunOutput {
    pub control: Vec<ControlVerdict>,
    pub model: Vec<ModelVerdict>,
    /// Action and outcome pairs recorded for learning.
    pub outcomes_learned: u64,
    /// Effect verdicts on learned expectations.
    pub learned_judged: u64,
}

/// Run the control and model filters over a simulated run.
pub fn run(
    contracts: Vec<Contract>,
    truth: &[TruthRecord],
    output: &[OutputRecord],
    cfg: ModelConfig,
) -> RunOutput {
    let mut f = ControlFilter::new(
        contracts.clone(),
        McpGate::new(),
        KernelEvidence::new(),
        FilterConfig {
            epoch_ns: sim_epoch_ns(),
            ..FilterConfig::default()
        },
    );
    f.signals.declare_truth(truth);
    let mut m = ModelFilter::new(
        contracts,
        SheafContradiction::default(),
        SonaLearner::default(),
        cfg,
    );
    m.declare_truth(truth);
    let mut end = 0;
    let mut actions: Vec<(Call, Value)> = Vec::new();
    for r in truth {
        match r {
            TruthRecord::Meta { duration_ns, .. } => end = *duration_ns,
            TruthRecord::Action {
                controller,
                action,
                target,
                at_ns,
                params,
            } if controller != "chaos" => {
                actions.push((
                    Call::from_params(*at_ns, controller, action, target, params),
                    params.clone(),
                ));
            }
            _ => {}
        }
    }
    actions.sort_by_key(|c| c.0.at_ns);
    let mut recs: Vec<(i64, &OutputRecord)> = output.iter().map(|r| (record_time(r), r)).collect();
    recs.sort_by_key(|x| x.0);
    let (mut i, mut j) = (0, 0);
    let mut control = Vec::new();
    let mut model = Vec::new();
    let mut t = 0;
    while t <= end + SEC {
        while i < recs.len() && recs[i].0 <= t {
            f.signals.observe(recs[i].1);
            m.observe(recs[i].1);
            i += 1;
        }
        while j < actions.len() && actions[j].0.at_ns <= t {
            let (call, params) = &actions[j];
            let v = f.evaluate(call, true);
            control.extend(f.advance(call.at_ns));
            m.on_call(call, params, &v, true, &f);
            control.push(v);
            j += 1;
        }
        control.extend(f.advance(t));
        m.advance(t, &f.signals);
        model.extend(m.take());
        t += SEC;
    }
    control.sort_by_key(|v| v.at_ns);
    model.sort_by_key(|v| v.at_ns);
    let learned_judged = model
        .iter()
        .filter(|v| {
            v.expected
                .as_ref()
                .is_some_and(|e| e.origin == EffectOrigin::Learned)
        })
        .count() as u64;
    RunOutput {
        control,
        model,
        outcomes_learned: m.learner().recorded(),
        learned_judged,
    }
}
