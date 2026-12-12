//! [`Coherence`] on `prime-radiant`'s sheaf coherence engine
//! (`CoherenceEngine`, crates/prime-radiant/src/coherence/engine.rs).
//!
//! Each node is a one-dimensional stalk; relations use identity
//! restriction maps, so an edge's energy is `(x_a - x_b)^2`. The callers
//! put each measurement relative to its own baseline into the state, so a
//! change shared by related signals leaves edges coherent.

use crate::traits::{Coherence, Sid};
use prime_radiant::coherence::{CoherenceConfig, CoherenceEngine};
use std::collections::{HashMap, HashSet};

pub struct SheafCoherence {
    engine: CoherenceEngine,
    /// Current state of each node (to skip unchanged updates).
    nodes: HashMap<Sid, f32>,
    edges: HashSet<(Sid, Sid)>,
    adj: HashMap<Sid, Vec<Sid>>,
}

impl Default for SheafCoherence {
    fn default() -> Self {
        SheafCoherence {
            engine: CoherenceEngine::new(CoherenceConfig {
                default_dimension: 1,
                // Sequential: the graphs are small and the result must not
                // depend on thread scheduling.
                parallel_threshold: usize::MAX,
                ..CoherenceConfig::default()
            }),
            nodes: HashMap::new(),
            edges: HashSet::new(),
            adj: HashMap::new(),
        }
    }
}

fn key(a: Sid, b: Sid) -> (Sid, Sid) {
    if a <= b { (a, b) } else { (b, a) }
}

impl SheafCoherence {
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }
    /// Each node's current state.
    pub fn node_states(&self) -> &HashMap<Sid, f32> {
        &self.nodes
    }
}

impl Coherence for SheafCoherence {
    /// `CoherenceEngine::update_node` at ruVector 36563ff deadlocks: it holds
    /// a `DashMap::get_mut` guard on the node while
    /// `invalidate_edges_for_node` calls `nodes.get` on the same key
    /// (crates/prime-radiant/src/coherence/engine.rs, lines 580-592 and
    /// 976-982). Until that is fixed upstream (ADR 16), a changed node is
    /// removed and re-added with its edges, which the engine supports.
    fn set_state(&mut self, node: Sid, x: f32) {
        match self.nodes.get(&node) {
            Some(&old) if old.to_bits() == x.to_bits() => return,
            Some(_) => {
                let _ = self.engine.remove_node(&node.to_string());
                let _ = self.engine.add_node(node.to_string(), vec![x]);
                for &n in self.adj.get(&node).map(Vec::as_slice).unwrap_or(&[]) {
                    let k = key(node, n);
                    let _ = self
                        .engine
                        .add_edge(k.0.to_string(), k.1.to_string(), 1.0, None);
                }
            }
            None => {
                if self.engine.add_node(node.to_string(), vec![x]).is_err() {
                    return;
                }
            }
        }
        self.nodes.insert(node, x);
    }

    fn remove(&mut self, node: Sid) {
        if self.nodes.remove(&node).is_some() {
            let _ = self.engine.remove_node(&node.to_string());
            self.edges.retain(|&(a, b)| a != node && b != node);
            for n in self.adj.remove(&node).unwrap_or_default() {
                if let Some(v) = self.adj.get_mut(&n) {
                    v.retain(|&m| m != node);
                }
            }
        }
    }

    fn relate(&mut self, a: Sid, b: Sid) {
        let k = key(a, b);
        if a == b
            || self.edges.contains(&k)
            || !self.nodes.contains_key(&a)
            || !self.nodes.contains_key(&b)
        {
            return;
        }
        if self
            .engine
            .add_edge(k.0.to_string(), k.1.to_string(), 1.0, None)
            .is_ok()
        {
            self.edges.insert(k);
            self.adj.entry(a).or_default().push(b);
            self.adj.entry(b).or_default().push(a);
        }
    }

    fn energies(&mut self) -> HashMap<(Sid, Sid), f32> {
        let e = self.engine.compute_energy();
        e.edge_energies
            .values()
            .filter_map(|ee| {
                let a = ee.source.parse().ok()?;
                let b = ee.target.parse().ok()?;
                Some((key(a, b), ee.energy))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_one_out_has_high_energy() {
        let mut c = SheafCoherence::default();
        c.set_state(1, 1.0);
        c.set_state(2, 1.02);
        c.set_state(3, 0.0);
        c.relate(1, 2);
        c.relate(1, 3);
        c.relate(2, 3);
        c.relate(2, 1);
        assert_eq!(c.edge_count(), 3);
        let e = c.energies();
        assert!(e[&(1, 2)] < 0.01);
        assert!(e[&(1, 3)] > 0.9 && e[&(2, 3)] > 0.9);
        c.set_state(3, 1.0);
        let e = c.energies();
        assert!(e[&(1, 3)] < 0.01);
        c.remove(3);
        assert_eq!(c.energies().len(), 1);
    }
}
