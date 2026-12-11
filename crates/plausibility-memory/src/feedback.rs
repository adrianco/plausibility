//! Operator feedback (ADR 14 step 4).
//!
//! Each confirm or dismiss is recorded twice:
//! - as a `ruvector-sona` trajectory (crates/sona/src/engine.rs:
//!   `SonaEngine::begin_trajectory`, `end_trajectory`; trajectory.rs:
//!   `TrajectoryBuilder::add_step`), with the flag's context as the query
//!   embedding and reward +1 (confirm) or -1 (dismiss), so the learning loop
//!   can find patterns of flags operators trust;
//! - as a causal edge in a `ruvector-graph` `GraphDB` (crates/ruvector-graph/src/graph.rs):
//!   `operator -[confirmed|dismissed {flag, at_ns}]-> series`.
//!
//! The penalty that acts on the filter is a bounded per-series count, not a
//! learned weight: each dismissal adds `step`, each confirmation subtracts
//! it, clamped to `[-1, 1]`. The cold path scales the series' drift decision
//! interval by `2^penalty` (so within `[h/2, 2h]`); canary checks, which are
//! contracts, are never relaxed.

use crate::traits::{Feedback, Judgement, Sid};
use ruvector_graph::{EdgeBuilder, GraphDB, NodeBuilder};
use ruvector_sona::{SonaConfig, SonaEngine};
use std::collections::HashMap;

pub const DIM: usize = 16;

pub struct OperatorFeedback {
    sona: SonaEngine,
    graph: GraphDB,
    penalty: HashMap<Sid, f32>,
    pub step: f32,
    pub records: u64,
}

impl Default for OperatorFeedback {
    fn default() -> Self {
        let sona = SonaEngine::with_config(SonaConfig {
            hidden_dim: DIM,
            embedding_dim: DIM,
            pattern_clusters: 4,
            trajectory_capacity: 1024,
            ..SonaConfig::default()
        });
        let graph = GraphDB::new();
        let _ = graph.create_node(NodeBuilder::new().id("operator").label("Operator").build());
        OperatorFeedback {
            sona,
            graph,
            penalty: HashMap::new(),
            step: 0.25,
            records: 0,
        }
    }
}

impl OperatorFeedback {
    /// Trajectories the learning loop has seen.
    pub fn trajectories(&self) -> u64 {
        self.sona.stats().trajectories_recorded
    }

    /// Causal edges recorded.
    pub fn edges(&self) -> usize {
        self.graph.edge_count()
    }

    /// Run sona's background loop now and return how many patterns it holds.
    pub fn learn(&self) -> usize {
        self.sona.force_learn();
        self.sona.get_all_patterns().len()
    }
}

fn fit(context: &[f32]) -> Vec<f32> {
    let mut v = vec![0.0f32; DIM];
    for (i, x) in context.iter().take(DIM).enumerate() {
        v[i] = if x.is_finite() { *x } else { 0.0 };
    }
    v
}

impl Feedback for OperatorFeedback {
    fn record(&mut self, series: Sid, flag: u16, j: Judgement, context: &[f32], t_ns: i64) {
        self.records += 1;
        let (reward, rel, delta) = match j {
            Judgement::Confirm => (1.0f32, "confirmed", -self.step),
            Judgement::Dismiss => (-1.0f32, "dismissed", self.step),
        };
        let ctx = fit(context);
        let mut b = self.sona.begin_trajectory(ctx.clone());
        b.add_step(ctx, vec![], reward);
        self.sona.end_trajectory(b, (reward + 1.0) / 2.0);

        let node = format!("s:{series}");
        if self.graph.get_node(&node).is_none() {
            let _ = self
                .graph
                .create_node(NodeBuilder::new().id(node.clone()).label("Series").build());
        }
        let e = EdgeBuilder::new("operator".to_string(), node, rel)
            .id(format!("fb:{}", self.records))
            .property("flag", i64::from(flag))
            .property("at_ns", t_ns)
            .build();
        let _ = self.graph.create_edge(e);

        let p = self.penalty.entry(series).or_default();
        *p = (*p + delta).clamp(-1.0, 1.0);
    }

    fn penalty(&self, series: Sid) -> f32 {
        self.penalty.get(&series).copied().unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_penalties_and_records() {
        let mut f = OperatorFeedback::default();
        for i in 0..10 {
            f.record(1, 1 << 9, Judgement::Dismiss, &[0.5, 0.1], i);
        }
        assert_eq!(f.penalty(1), 1.0, "bounded above");
        for i in 0..20 {
            f.record(2, 1 << 9, Judgement::Confirm, &[0.9, 0.8], i);
        }
        assert_eq!(f.penalty(2), -1.0, "bounded below");
        f.record(1, 1 << 9, Judgement::Confirm, &[0.5, 0.1], 11);
        assert_eq!(f.penalty(1), 0.75);
        assert_eq!(f.penalty(3), 0.0);
        assert_eq!(f.edges(), 31);
        assert_eq!(f.records, 31);
    }
}
