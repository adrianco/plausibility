//! [`Gate`] on `ruvector-proof-gate` (crates/ruvector-proof-gate/src/gate.rs,
//! `HashChainGate`, `WriteGate::admit`, `verify_receipt`).
//!
//! `ruvector-proof-gate` is a witness log: it admits every well-formed write
//! and returns a hash-chained receipt; it has no notion of evidence. The
//! minimum-evidence rule is therefore ours and runs first; only a baseline
//! that passes it is written to the chain, and only a baseline with a
//! receipt is used (ADR 14, docs/spec/cold-path.md, "Baselines and drift").

use crate::traits::{Admission, Evidence, Gate};
use ruvector_proof_gate::{HashChainGate, WriteGate, WritePayload, WriteReceipt};

/// Minimum-evidence rule.
#[derive(Clone, Debug)]
pub struct EvidenceRule {
    /// At least this many observations.
    pub min_n: u32,
    /// The two halves' means may differ by at most this many sigmas: a
    /// baseline learned across a trend is not a baseline.
    pub max_half_shift: f64,
}

impl Default for EvidenceRule {
    fn default() -> Self {
        EvidenceRule {
            min_n: 20,
            max_half_shift: 1.0,
        }
    }
}

pub struct ProofGate {
    pub rule: EvidenceRule,
    chain: HashChainGate,
    receipts: Vec<WriteReceipt>,
    rejected: u64,
}

impl ProofGate {
    pub fn new(rule: EvidenceRule) -> Self {
        ProofGate {
            rule,
            chain: HashChainGate::new(),
            receipts: Vec::new(),
            rejected: 0,
        }
    }

    /// The chain root after all admissions (for the witness log).
    pub fn root(&self) -> [u8; 32] {
        self.chain.chain_root()
    }

    fn sufficient(&self, e: &Evidence) -> bool {
        e.n >= self.rule.min_n
            && e.mean.is_finite()
            && e.sigma.is_finite()
            && e.sigma > 0.0
            && (e.halves.0 - e.halves.1).abs() <= self.rule.max_half_shift * e.sigma
    }
}

impl Gate for ProofGate {
    fn admit(&mut self, e: &Evidence) -> Option<Admission> {
        if !self.sufficient(e) {
            self.rejected += 1;
            return None;
        }
        let meta = format!(
            "{}:{}:n={}:halves={:.6},{:.6}",
            e.series, e.metric, e.n, e.halves.0, e.halves.1
        );
        let p = WritePayload::new(e.series, vec![e.mean as f32, e.sigma as f32])
            .with_metadata(meta.into_bytes())
            .with_timestamp(e.at_ns.max(0) as u64);
        let r = self.chain.admit(&p).ok()?;
        let a = Admission {
            sequence: r.sequence,
            commitment: r.chain_commitment,
        };
        self.receipts.push(r);
        Some(a)
    }

    fn verify(&self, a: &Admission) -> bool {
        self.receipts
            .get(a.sequence as usize)
            .is_some_and(|r| r.chain_commitment == a.commitment && self.chain.verify_receipt(r))
    }

    fn admitted(&self) -> u64 {
        self.receipts.len() as u64
    }

    fn rejected(&self) -> u64 {
        self.rejected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(n: u32, halves: (f64, f64)) -> Evidence {
        Evidence {
            series: 7,
            metric: "lag",
            mean: 100.0,
            sigma: 10.0,
            n,
            halves,
            at_ns: 1,
        }
    }

    #[test]
    fn evidence_rule_then_receipt() {
        let mut g = ProofGate::new(EvidenceRule::default());
        assert!(g.admit(&ev(5, (100.0, 100.0))).is_none(), "too few");
        assert!(g.admit(&ev(40, (90.0, 110.0))).is_none(), "trend");
        let a = g.admit(&ev(40, (98.0, 102.0))).expect("admitted");
        assert!(g.verify(&a));
        let mut forged = a.clone();
        forged.commitment[0] ^= 1;
        assert!(!g.verify(&forged));
        assert_eq!((g.admitted(), g.rejected()), (1, 2));
    }
}
