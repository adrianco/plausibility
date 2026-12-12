//! [`EffectLearner`] on `ruvector-sona` trajectories
//! (crates/sona/src/engine.rs: `begin_trajectory`, `end_trajectory`,
//! `force_learn`, `find_patterns`; reasoning_bank.rs: `compute_embedding`,
//! `extract_patterns`, `find_similar`).
//!
//! Each outcome is one trajectory: the query embedding is a hashed two-hot
//! code of the action's key (controller, action, component kind) in the
//! first [`KEY_DIMS`] dimensions; one step's activations hold the relative
//! changes of the candidate signals in the last [`CANDIDATES`] dimensions.
//! Sona embeds a trajectory as the query plus the reward-weighted step,
//! L2-normalised, and clusters embeddings into patterns (K-means, with
//! deterministic initialisation). A pattern therefore holds which signals
//! moved, and which way, for actions like the query, but not how far: the
//! magnitude comes from the recorded changes of the key itself.

use crate::traits::{CANDIDATES, EffectLearner};
use ruvector_sona::{SonaConfig, SonaEngine};
use std::collections::HashMap;

pub const KEY_DIMS: usize = 29;
pub const DIM: usize = KEY_DIMS + CANDIDATES;

pub struct SonaLearner {
    sona: SonaEngine,
    by_key: HashMap<String, Vec<[f32; CANDIDATES]>>,
    dirty: bool,
    recorded: u64,
    /// Outcomes of a key needed before its effect is used.
    pub min_outcomes: usize,
    /// Cosine similarity between the key's query and a pattern.
    pub min_similarity: f32,
    /// Weight of the strongest effect dimension in the pattern.
    pub min_weight: f32,
}

impl Default for SonaLearner {
    fn default() -> Self {
        SonaLearner {
            sona: SonaEngine::with_config(SonaConfig {
                hidden_dim: DIM,
                embedding_dim: DIM,
                pattern_clusters: 16,
                trajectory_capacity: 4096,
                ..SonaConfig::default()
            }),
            by_key: HashMap::new(),
            dirty: false,
            recorded: 0,
            min_outcomes: 3,
            min_similarity: 0.5,
            min_weight: 0.1,
        }
    }
}

fn fnv(s: &str, seed: u64) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn query(key: &str) -> Vec<f32> {
    let mut q = vec![0.0f32; DIM];
    q[(fnv(key, 1) % KEY_DIMS as u64) as usize] += 1.0;
    q[(fnv(key, 2) % KEY_DIMS as u64) as usize] += 1.0;
    q
}

impl SonaLearner {
    /// Patterns sona holds.
    pub fn patterns(&self) -> usize {
        self.sona.get_all_patterns().len()
    }
}

impl EffectLearner for SonaLearner {
    fn record(&mut self, key: &str, changes: [f32; CANDIDATES]) {
        let q = query(key);
        let mut act = vec![0.0f32; DIM];
        for (i, c) in changes.iter().enumerate() {
            act[KEY_DIMS + i] = c.clamp(-1.0, 1.0);
        }
        let mut b = self.sona.begin_trajectory(q);
        b.add_step(act, vec![], 1.0);
        self.sona.end_trajectory(b, 1.0);
        self.by_key
            .entry(key.to_string())
            .or_default()
            .push(changes);
        self.dirty = true;
        self.recorded += 1;
    }

    fn expect(&mut self, key: &str) -> Option<(usize, i8, f64)> {
        let seen = self.by_key.get(key)?;
        if seen.len() < self.min_outcomes {
            return None;
        }
        if self.dirty {
            self.sona.force_learn();
            self.dirty = false;
        }
        let q = query(key);
        let p = self.sona.find_patterns(&q, 1).into_iter().next()?;
        if p.similarity(&q) < self.min_similarity {
            return None;
        }
        let eff = &p.centroid[KEY_DIMS..];
        let (i, w) = eff
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))?;
        if w.abs() < self.min_weight {
            return None;
        }
        let mut mags: Vec<f64> = seen.iter().map(|c| f64::from(c[i].abs())).collect();
        mags.sort_by(f64::total_cmp);
        let median = mags[mags.len() / 2];
        Some((i, if *w > 0.0 { 1 } else { -1 }, (median / 2.0).max(0.05)))
    }

    fn recorded(&self) -> u64 {
        self.recorded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_direction_of_the_signal_that_moves() {
        let mut l = SonaLearner::default();
        for k in 0..4 {
            let d = 0.3 + 0.02 * k as f32;
            l.record("autoscaler/scale_in/payment", [d, 0.01, -0.02]);
            l.record("ai_sre/shift_traffic/zone", [0.0, 0.02, -0.9]);
        }
        assert_eq!(l.recorded(), 8);
        let (i, s, m) = l.expect("autoscaler/scale_in/payment").unwrap();
        assert_eq!((i, s), (0, 1));
        assert!(m > 0.1 && m < 0.2, "{m}");
        let (i, s, _) = l.expect("ai_sre/shift_traffic/zone").unwrap();
        assert_eq!((i, s), (2, -1));
        assert!(l.expect("operator/restart/fraud").is_none());
        assert!(l.patterns() > 0);
    }
}
