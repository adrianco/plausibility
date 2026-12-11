//! Model filter verdicts (`model.jsonl`, docs/spec/model-filter.md).
//!
//! One record per controller call the model filter saw, per expected effect
//! judged at its deadline, and per timer finding (missing inputs, plan
//! revisions). Flags are a separate set of eight bits, one per model hazard
//! in DESIGN.md's model filter table.

use crate::control::VerdictSource;
use serde::{Deserialize, Serialize};

/// Model-hazard flag bits.
pub mod model_flags {
    pub const MISMATCH: u8 = 1 << 0;
    pub const MISSING_INPUTS: u8 = 1 << 1;
    pub const MISSING_UPDATES: u8 = 1 << 2;
    pub const TOO_RAPID: u8 = 1 << 3;
    pub const INFREQUENT: u8 = 1 << 4;
    pub const DELAYED: u8 = 1 << 5;
    pub const COORDINATION: u8 = 1 << 6;
    pub const DEGRADATION: u8 = 1 << 7;
    pub const MASK: u8 = 0xff;

    /// Hazard names, indexed by bit. These are also truth injection hazard
    /// names of the model scenarios.
    pub const NAMES: [&str; 8] = [
        "model_mismatch",
        "model_missing_inputs",
        "model_missing_updates",
        "model_updates_too_rapid",
        "model_updates_infrequent",
        "model_updates_delayed",
        "model_coordination",
        "model_degradation",
    ];

    /// Flag bit for a model hazard, including the two scenario names that
    /// predate the flags (`wrong_bottleneck` is a mismatch, `stale_runbook`
    /// a missing update).
    pub fn for_hazard(h: &str) -> Option<u8> {
        match h {
            "wrong_bottleneck" => Some(MISMATCH),
            "stale_runbook" => Some(MISSING_UPDATES),
            _ => NAMES.iter().position(|n| *n == h).map(|b| 1 << b),
        }
    }

    /// Names of the flags set in `bits`.
    pub fn names(bits: u8) -> Vec<String> {
        (0..8)
            .filter(|b| bits & (1 << b) != 0)
            .map(|b| NAMES[b].to_string())
            .collect()
    }
}

/// Where an expected effect came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectOrigin {
    /// The contract action's `expected_effect`.
    Contract,
    /// Declared by the call itself.
    Call,
    /// Learned from earlier action and outcome pairs (lower confidence).
    Learned,
}

/// An expected effect as judged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Expected {
    pub signal: String,
    pub zone: String,
    /// `up` or `down`.
    pub direction: String,
    pub magnitude: f64,
    pub deadline_s: f64,
    pub origin: EffectOrigin,
}

/// One line of `model.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelVerdict {
    pub at_ns: i64,
    pub controller: String,
    pub action: String,
    pub target: String,
    pub source: VerdictSource,
    pub flags: u8,
    pub hazards: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// The effect judged (effect verdicts only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<Expected>,
    /// Relative change observed in the expected direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved: Option<f64>,
    /// `1 - achieved / magnitude`, clamped to `[0, 2]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prediction_error: Option<f64>,
    /// `prime-radiant` residual energy of this expectation against its
    /// observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy: Option<f64>,
    /// The controller's mean energy over its recent expectations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contradiction: Option<f64>,
    /// The controller's upper CUSUM sum of prediction error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cusum: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::model_flags::*;

    #[test]
    fn names_round_trip() {
        for (b, n) in NAMES.iter().enumerate() {
            assert_eq!(for_hazard(n), Some(1 << b));
        }
        assert_eq!(for_hazard("wrong_bottleneck"), Some(MISMATCH));
        assert_eq!(for_hazard("stale_runbook"), Some(MISSING_UPDATES));
        assert_eq!(for_hazard("zeroed"), None);
        assert_eq!(
            names(MISMATCH | DEGRADATION),
            vec!["model_mismatch", "model_degradation"]
        );
    }
}
