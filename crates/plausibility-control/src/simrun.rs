//! Simulator integration: every action of a real controller in a run's
//! truth (never the `chaos` injector) goes through the control filter at
//! its time, with the observability filter's verdicts up to that time as
//! the signal state. The simulator does not react to holds or denies: the
//! filter judges the action stream as recorded.

use crate::contract::{Contract, parse_date_days};
use crate::filter::{Call, ControlFilter, FilterConfig};
use crate::gate::{KernelEvidence, McpGate};
use plausibility_corpus::{ControlVerdict, OutputRecord, TruthRecord};

const SEC: i64 = 1_000_000_000;

/// Wall-clock date of simulated time 0 (for contract exercise dates).
pub const SIM_EPOCH: &str = "2026-12-10";

pub fn sim_epoch_ns() -> i64 {
    parse_date_days(SIM_EPOCH).unwrap_or(0) * 86_400 * SEC
}

fn record_time(r: &OutputRecord) -> i64 {
    match r {
        OutputRecord::Sample { arrival_ns, .. } => *arrival_ns,
        OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
        OutputRecord::Missing { deadline_ns, .. } => *deadline_ns,
    }
}

/// Run the control filter over a simulated run.
pub fn run(
    contracts: Vec<Contract>,
    truth: &[TruthRecord],
    output: &[OutputRecord],
) -> Vec<ControlVerdict> {
    let mut f = ControlFilter::new(
        contracts,
        McpGate::new(),
        KernelEvidence::new(),
        FilterConfig {
            epoch_ns: sim_epoch_ns(),
            ..FilterConfig::default()
        },
    );
    f.signals.declare_truth(truth);
    let mut end = 0;
    let mut actions = Vec::new();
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
                actions.push(Call::from_params(
                    *at_ns, controller, action, target, params,
                ));
            }
            _ => {}
        }
    }
    actions.sort_by_key(|c| c.at_ns);
    let mut recs: Vec<(i64, &OutputRecord)> = output.iter().map(|r| (record_time(r), r)).collect();
    recs.sort_by_key(|x| x.0);
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    let mut t = 0;
    while t <= end + SEC {
        while i < recs.len() && recs[i].0 <= t {
            f.signals.observe(recs[i].1);
            i += 1;
        }
        while j < actions.len() && actions[j].at_ns <= t {
            let v = f.evaluate(&actions[j], true);
            out.extend(f.advance(actions[j].at_ns));
            out.push(v);
            j += 1;
        }
        out.extend(f.advance(t));
        t += SEC;
    }
    out.sort_by_key(|v| v.at_ns);
    out
}
