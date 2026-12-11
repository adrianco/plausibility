//! Control filter verdicts (`control.jsonl`, docs/spec/control-filter.md).
//!
//! One record per controller action (tool call) the control filter judged,
//! and per timer verdict (an expected action not provided, an action applied
//! too long). Flags are a separate set of ten bits from the sensor verdict's.

use serde::{Deserialize, Serialize};

/// Control-hazard flag bits (DESIGN.md "Control filter" table).
pub mod control_flags {
    pub const NOT_PROVIDED: u16 = 1 << 0;
    pub const UNSAFE: u16 = 1 << 1;
    pub const TOO_EARLY: u16 = 1 << 2;
    pub const TOO_LATE: u16 = 1 << 3;
    pub const WRONG_SEQUENCE: u16 = 1 << 4;
    pub const STOPPED_TOO_SOON: u16 = 1 << 5;
    pub const APPLIED_TOO_LONG: u16 = 1 << 6;
    pub const CONFLICT: u16 = 1 << 7;
    pub const COORDINATION: u16 = 1 << 8;
    pub const DEGRADATION: u16 = 1 << 9;
    pub const MASK: u16 = 0x03ff;

    /// Hazard names, indexed by bit. These are also the truth injection
    /// hazard names of the control-path scenarios.
    pub const NAMES: [&str; 10] = [
        "not_provided",
        "unsafe_action",
        "action_too_early",
        "action_too_late",
        "wrong_sequence",
        "stopped_too_soon",
        "applied_too_long",
        "conflicting_action",
        "control_coordination",
        "control_degradation",
    ];

    /// Flag bit for a control hazard name.
    pub fn for_hazard(h: &str) -> Option<u16> {
        NAMES.iter().position(|n| *n == h).map(|b| 1 << b)
    }

    /// Names of the flags set in `bits`.
    pub fn names(bits: u16) -> Vec<String> {
        (0..10)
            .filter(|b| bits & (1 << b) != 0)
            .map(|b| NAMES[b].to_string())
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlDecision {
    Allow,
    Hold,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictSource {
    /// A tool call (controller action) judged before it runs.
    Call,
    /// A deadline passed (not provided, applied too long).
    Timer,
}

/// The coherence gate's receipt for a decision (ruVector `mcp-gate`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateReceipt {
    pub sequence: u64,
    /// The gate's own decision: `permit`, `defer` or `deny`.
    pub gate: String,
    pub e_value: f64,
    pub hash: String,
    pub previous_hash: String,
}

/// One line of `control.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControlVerdict {
    pub at_ns: i64,
    pub controller: String,
    pub action: String,
    pub target: String,
    pub source: VerdictSource,
    pub decision: ControlDecision,
    pub flags: u16,
    pub hazards: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    /// Lowest confidence (0 to 255) among the signals the controller reads
    /// for this target, if any were found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<u8>,
    /// Evidence given to the gate, 0 to 1.
    pub coherence: f64,
    /// The controller's accumulated evidence (`cognitum-gate-kernel` tile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_e_value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<GateReceipt>,
}

#[cfg(test)]
mod tests {
    use super::control_flags::*;

    #[test]
    fn names_round_trip() {
        for (b, n) in NAMES.iter().enumerate() {
            assert_eq!(for_hazard(n), Some(1 << b));
        }
        assert_eq!(
            names(CONFLICT | UNSAFE),
            vec!["unsafe_action", "conflicting_action"]
        );
        assert_eq!(for_hazard("zeroed"), None);
    }
}
