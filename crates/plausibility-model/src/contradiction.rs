//! [`Contradiction`] on `prime-radiant`'s sheaf coherence engine, through
//! `plausibility-memory`'s `SheafCoherence` (one-dimensional stalks,
//! identity restriction maps, changed nodes removed and re-added because
//! `CoherenceEngine::update_node` deadlocks at ruVector 36563ff,
//! crates/prime-radiant/src/coherence/engine.rs lines 580 to 592 and 976 to
//! 982).
//!
//! Each expectation is a node with state 1 (the expected change, normalised
//! by its magnitude) and its observation a node with state `x` (the change
//! achieved, normalised the same way); the edge between them has energy
//! `(1 - x)^2`.

use crate::traits::Contradiction;
use plausibility_memory::coherence::SheafCoherence;
use plausibility_memory::traits::Coherence;

#[derive(Default)]
pub struct SheafContradiction {
    sheaf: SheafCoherence,
}

fn nodes(id: u64) -> (u64, u64) {
    (id * 2, id * 2 + 1)
}

impl SheafContradiction {
    pub fn edges(&self) -> usize {
        self.sheaf.edge_count()
    }
}

impl Contradiction for SheafContradiction {
    fn judge(&mut self, id: u64, x: f64) -> f64 {
        let (e, o) = nodes(id);
        self.sheaf.set_state(e, 1.0);
        self.sheaf.set_state(o, x as f32);
        self.sheaf.relate(e, o);
        let k = (e.min(o), e.max(o));
        self.sheaf
            .energies()
            .get(&k)
            .map_or(f64::NAN, |v| f64::from(*v))
    }

    fn forget(&mut self, id: u64) {
        let (e, o) = nodes(id);
        self.sheaf.remove(e);
        self.sheaf.remove(o);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_is_squared_shortfall() {
        let mut c = SheafContradiction::default();
        assert!(c.judge(1, 1.0) < 1e-6);
        assert!((c.judge(2, 0.0) - 1.0).abs() < 1e-6);
        assert!((c.judge(3, -1.0) - 4.0).abs() < 1e-5);
        assert!((c.judge(4, 0.5) - 0.25).abs() < 1e-6);
        assert_eq!(c.edges(), 4);
        c.forget(2);
        assert_eq!(c.edges(), 3);
    }
}
