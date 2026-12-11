//! ruVector's coherence gate behind two traits (ADR 10, ADR 13).
//!
//! - [`Gate`]: the decision and its receipt, from `mcp-gate`
//!   (`McpGateTools::permit_action`, `get_receipt`) over a
//!   `cognitum-gate-tilezero` `TileZero`.
//! - [`Evidence`]: each controller's accumulated evidence, from a
//!   `cognitum-gate-kernel` `TileState` per controller.
//!
//! What the gate reads (checked in source at 36563ff, docs/spec/control-filter.md):
//! `TileZero::decide` ignores the action context; its evidence is the mean
//! coherence of the tiles reported through `collect_reports`, times 100,
//! against `tau_permit` (100) and `tau_deny` (0.01). So the filter's
//! evidence for a call goes in as the coherence of one tile.

use cognitum_gate_kernel::TileState;
use cognitum_gate_kernel::delta::{Delta, Observation};
use cognitum_gate_kernel::evidence::LOG_E_VERY_STRONG;
use cognitum_gate_tilezero::{GateThresholds, TileReport, TileZero};
use mcp_gate::{
    ContextInfo, GetReceiptRequest, McpGateTools, PermitActionRequest, PermitActionResponse,
    TargetInfo,
};
use plausibility_corpus::{ControlDecision, GateReceipt};
use std::collections::HashMap;
use std::sync::Arc;

/// What the gate is asked about.
#[derive(Clone, Debug)]
pub struct GateRequest {
    pub action_id: String,
    pub action: String,
    pub target: String,
    pub controller: String,
    /// Evidence for the call, 0 (incoherent) to 1 (coherent).
    pub coherence: f64,
}

#[derive(Clone, Debug)]
pub struct GateOutcome {
    pub decision: ControlDecision,
    pub receipt: Option<GateReceipt>,
}

pub trait Gate {
    fn decide(&mut self, req: &GateRequest) -> GateOutcome;
}

pub trait Evidence {
    /// Record one call of `controller` (clean: no control flag) and return
    /// the controller's accumulated e-value.
    fn observe(&mut self, controller: &str, clean: bool) -> f64;
    /// Current e-value without recording anything.
    fn e_value(&self, controller: &str) -> f64;
}

/// `mcp-gate` over `TileZero` with the gate's default thresholds.
pub struct McpGate {
    rt: tokio::runtime::Runtime,
    tilezero: Arc<tokio::sync::RwLock<TileZero>>,
    tools: McpGateTools,
}

impl McpGate {
    pub fn new() -> Self {
        let tilezero = Arc::new(tokio::sync::RwLock::new(TileZero::new(
            GateThresholds::default(),
        )));
        let tools = McpGateTools::new(tilezero.clone());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("tokio runtime");
        McpGate {
            rt,
            tilezero,
            tools,
        }
    }
}

impl Default for McpGate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate for McpGate {
    fn decide(&mut self, req: &GateRequest) -> GateOutcome {
        let report = TileReport {
            tile_id: 1,
            coherence: req.coherence.clamp(0.0, 1.0) as f32,
            boundary_moved: false,
            suspicious_edges: Vec::new(),
            e_value: (req.coherence * 100.0) as f32,
            witness_fragment: None,
        };
        let request = PermitActionRequest {
            action_id: req.action_id.clone(),
            action_type: req.action.clone(),
            target: TargetInfo {
                device: Some(req.target.clone()),
                path: None,
                extra: Default::default(),
            },
            context: ContextInfo {
                agent_id: req.controller.clone(),
                session_id: None,
                prior_actions: Vec::new(),
                urgency: "normal".into(),
            },
        };
        let tilezero = self.tilezero.clone();
        let tools = &self.tools;
        self.rt.block_on(async move {
            tilezero.read().await.collect_reports(&[report]).await;
            let resp = match tools.permit_action(request).await {
                Ok(r) => r,
                // The gate failed: hold, and say so with no receipt.
                Err(_) => {
                    return GateOutcome {
                        decision: ControlDecision::Hold,
                        receipt: None,
                    };
                }
            };
            let (decision, gate, seq, e_value) = match &resp {
                PermitActionResponse::Permit(p) => (
                    ControlDecision::Allow,
                    "permit",
                    p.receipt_sequence,
                    p.witness.evidential.e_value,
                ),
                PermitActionResponse::Defer(d) => (
                    ControlDecision::Hold,
                    "defer",
                    d.receipt_sequence,
                    d.witness.evidential.e_value,
                ),
                PermitActionResponse::Deny(d) => (
                    ControlDecision::Deny,
                    "deny",
                    d.receipt_sequence,
                    d.witness.evidential.e_value,
                ),
            };
            let receipt = tools
                .get_receipt(GetReceiptRequest { sequence: seq })
                .await
                .ok()
                .map(|r| GateReceipt {
                    sequence: r.sequence,
                    gate: gate.to_string(),
                    e_value,
                    hash: r.receipt_hash,
                    previous_hash: r.previous_hash,
                });
            GateOutcome { decision, receipt }
        })
    }
}

/// One `cognitum-gate-kernel` tile per controller. Each call adds one
/// witness observation (likelihood ratio 2 when clean, 0.5 when flagged);
/// clean calls are not added once the e-value exceeds 100, so a long clean
/// record cannot hide a run of flagged calls.
#[derive(Default)]
pub struct KernelEvidence {
    tiles: HashMap<String, Box<TileState>>,
    ticks: u32,
}

impl KernelEvidence {
    pub fn new() -> Self {
        Self::default()
    }

    fn log2_e(tile: &TileState) -> i32 {
        tile.evidence.global_log_e
    }
}

impl Evidence for KernelEvidence {
    fn observe(&mut self, controller: &str, clean: bool) -> f64 {
        let n = self.tiles.len();
        let tile = self
            .tiles
            .entry(controller.to_string())
            .or_insert_with(|| Box::new(TileState::new((n % 255 + 1) as u8)));
        if !(clean && Self::log2_e(tile) > LOG_E_VERY_STRONG) {
            let obs = Observation {
                vertex: 0,
                obs_type: Observation::TYPE_WITNESS,
                flags: u8::from(clean),
                value: 0,
            };
            let _ = tile.ingest_delta(&Delta::observation(obs));
            self.ticks = self.ticks.wrapping_add(1);
            let report = tile.tick(self.ticks);
            return 2f64.powf(f64::from(report.log_e_value) / 65536.0);
        }
        2f64.powf(f64::from(Self::log2_e(tile)) / 65536.0)
    }

    fn e_value(&self, controller: &str) -> f64 {
        self.tiles
            .get(controller)
            .map_or(1.0, |t| 2f64.powf(f64::from(Self::log2_e(t)) / 65536.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(c: f64) -> GateRequest {
        GateRequest {
            action_id: format!("t-{c}"),
            action: "scale_out".into(),
            target: "api.a".into(),
            controller: "ai_sre".into(),
            coherence: c,
        }
    }

    #[test]
    fn gate_maps_evidence_to_decisions_with_chained_receipts() {
        let mut g = McpGate::new();
        let a = g.decide(&req(1.0));
        let h = g.decide(&req(0.5));
        let d = g.decide(&req(0.0));
        let a2 = g.decide(&req(1.0));
        assert_eq!(a.decision, ControlDecision::Allow);
        assert_eq!(h.decision, ControlDecision::Hold);
        assert_eq!(d.decision, ControlDecision::Deny);
        assert_eq!(
            a2.decision,
            ControlDecision::Allow,
            "evidence is per call, not sticky"
        );
        let (ra, rh) = (a.receipt.unwrap(), h.receipt.unwrap());
        assert_eq!(ra.gate, "permit");
        assert_eq!(rh.gate, "defer");
        assert_eq!(rh.previous_hash, ra.hash, "receipts are hash-chained");
        assert_eq!(d.receipt.unwrap().gate, "deny");
    }

    #[test]
    fn kernel_evidence_accumulates_and_caps() {
        let mut e = KernelEvidence::new();
        assert_eq!(e.e_value("x"), 1.0);
        assert!((e.observe("x", true) - 2.0).abs() < 1e-3);
        for _ in 0..20 {
            e.observe("x", true);
        }
        let capped = e.e_value("x");
        assert!(capped > 100.0 && capped < 300.0, "{capped}");
        for _ in 0..15 {
            e.observe("x", false);
        }
        assert!(e.e_value("x") < 0.01);
        assert_eq!(e.e_value("y"), 1.0);
    }
}
