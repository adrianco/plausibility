//! Scenario files (`scenarios/*.toml`).
//!
//! ```toml
//! name = "single-missing"
//! description = "..."
//! duration_s = 1800
//! base_rps = 200.0          # per-zone peak customer load
//! start_hour = 10.0         # diurnal phase at t = 0
//! time_compression = 1.0    # diurnal hours advanced per simulated hour
//!
//! [[injection]]
//! hazard = "missing"
//! select = { name = "payment.requests_total", zone = "a" }
//! start_s = 300
//! duration_s = 60
//! params = {}
//!
//! [[fault]]                 # real system faults (not sensor hazards)
//! kind = "zone_failure"     # zone_failure | capacity_loss | load_surge
//! zone = "a"
//! component = "payment"
//! start_s = 600
//! duration_s = 300
//!
//! [[drain]]                 # planned drain (declared shift_traffic / restore_traffic)
//! zone = "a"
//! component = "payment"     # absent: evacuate the whole zone
//! start_s = 600
//! duration_s = 300          # absent: never restored (a forgotten drain)
//! deadline_s = 900          # declared restore deadline (params.deadline_s)
//! scale_to_zero = false     # true: scale_to_zero / scale_out; the component's series stop
//!
//! [cluster]                 # opt-in capacity layer (ADR 22): nodes, pods,
//! node_cpu = 4.0            # a scheduler, pending pods, a simulated Karpenter
//! pod_cpu = 0.5
//! nodes_per_zone = 3
//! hpa_reads = "telemetry"   # or "model" (the autoscaler reads the true model)
//! [cluster.karpenter]
//! batch_s = 10
//! launch_s = { median = 45, p99 = 120 }
//! consolidate_after_s = 60
//! budget_nodes = "10%"
//! limit_nodes = 30
//!
//! [[control]]               # control and model hazards
//! kind = "conflicting_action"   # conflicting_action | stale_runbook | wrong_bottleneck | model_* (see CONTROL_KINDS)
//! zone = "b"
//! component = "payment"
//! at_s = 900
//! ```

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const SENSOR_HAZARDS: [&str; 10] = [
    "missing",
    "zeroed",
    "overflow",
    "corrupt",
    "out_of_order",
    "too_rapid",
    "infrequent",
    "delayed",
    "coordination",
    "degradation",
];

/// Control hazards of the capacity layer (`[[control]]`, needs `[cluster]`
/// with `[cluster.karpenter]`): consolidation loops, a consolidation past
/// the disruption budget, and Karpenter consolidating in a zone where the
/// HPA has just scaled out.
pub const CLUSTER_CONTROL_KINDS: [&str; 3] = [
    "karpenter_churn",
    "karpenter_budget",
    "hpa_karpenter_conflict",
];

/// Faults of the capacity layer (`[[fault]]`, need `[cluster]`).
pub const CLUSTER_FAULTS: [&str; 6] = [
    "launch_failure",
    "spot_interruption",
    "metrics_stale",
    "metrics_down",
    "nodepool_limit",
    "zone_label_mismatch",
];

/// Control and model hazard kinds a scenario may script (`[[control]]`).
pub const CONTROL_KINDS: [&str; 19] = [
    "conflicting_action",
    "stale_runbook",
    "wrong_bottleneck",
    "unsafe_action",
    "unsafe_low_confidence",
    "action_too_early",
    "action_too_late",
    "wrong_sequence",
    "stopped_too_soon",
    "applied_too_long",
    "control_coordination",
    "control_degradation",
    "not_provided",
    "model_missing_inputs",
    "model_updates_delayed",
    "model_coordination",
    "model_updates_too_rapid",
    "model_updates_infrequent",
    "model_degradation",
];

fn d_base_rps() -> f64 {
    200.0
}
fn d_start_hour() -> f64 {
    10.0
}
fn d_one() -> f64 {
    1.0
}
fn d_amp() -> f64 {
    0.25
}
fn d_retries() -> u32 {
    3
}
fn d_strikes() -> u32 {
    3
}
fn d_control_duration() -> f64 {
    600.0
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The public report a scenario was written from (incident scenarios).
    #[serde(default)]
    pub source_url: String,
    /// Narrative notes shown on the replay timeline; they do not change the
    /// simulation.
    #[serde(default, rename = "note")]
    pub notes: Vec<NoteSpec>,
    pub duration_s: f64,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default = "d_base_rps")]
    pub base_rps: f64,
    #[serde(default = "d_start_hour")]
    pub start_hour: f64,
    #[serde(default = "d_one")]
    pub time_compression: f64,
    #[serde(default = "d_amp")]
    pub diurnal_amplitude: f64,
    /// API retries per failed request (the retry-storm amplifier).
    #[serde(default = "d_retries")]
    pub max_retries: u32,
    /// Consecutive 15 s checks of a high error ratio before the AI SRE agent
    /// shifts traffic away from a zone.
    #[serde(default = "d_strikes")]
    pub ai_sre_strikes: u32,
    #[serde(default, rename = "injection")]
    pub injections: Vec<InjectionSpec>,
    #[serde(default, rename = "fault")]
    pub faults: Vec<FaultSpec>,
    #[serde(default, rename = "control")]
    pub controls: Vec<ControlSpec>,
    /// Planned drains, announced by the operator (docs/spec/cold-path.md,
    /// "Planned drains").
    #[serde(default, rename = "drain")]
    pub drains: Vec<DrainSpec>,
    /// Benign-but-messy behaviour of real systems (all off by default).
    #[serde(default)]
    pub messy: Messy,
    /// The capacity layer (ADR 22, decision 7). Absent: the run is exactly
    /// as without it.
    #[serde(default)]
    pub cluster: Option<ClusterSpec>,
}

fn d_node_cpu() -> f64 {
    4.0
}
fn d_pod_cpu() -> f64 {
    0.5
}
fn d_nodes_per_zone() -> u32 {
    3
}
fn d_hpa_reads() -> String {
    "model".into()
}
fn d_batch() -> f64 {
    10.0
}
fn d_consolidate_after() -> f64 {
    60.0
}
fn d_budget() -> String {
    "10%".into()
}
fn d_limit() -> u32 {
    30
}
fn d_nodepool() -> String {
    "default".into()
}
fn d_registration() -> f64 {
    30.0
}

/// Nodes per zone with allocatable CPU, each component instance a pod with
/// a CPU request, a first-fit-decreasing scheduler, and pending pods.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterSpec {
    /// Allocatable CPU per node (cores).
    #[serde(default = "d_node_cpu")]
    pub node_cpu: f64,
    /// CPU request of every pod (cores).
    #[serde(default = "d_pod_cpu")]
    pub pod_cpu: f64,
    #[serde(default = "d_nodes_per_zone")]
    pub nodes_per_zone: u32,
    /// `model`: the autoscaler reads the true utilisation (as without a
    /// cluster). `telemetry`: it reads `<component>.k8s.cpu_pct` as
    /// delivered, so stale or missing metrics mislead it as they mislead a
    /// real HPA.
    #[serde(default = "d_hpa_reads")]
    pub hpa_reads: String,
    /// The simulated Karpenter; absent, nodes are fixed.
    #[serde(default)]
    pub karpenter: Option<KarpenterSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KarpenterSpec {
    /// NodePool name: actions target `<nodepool>.<zone>`.
    #[serde(default = "d_nodepool")]
    pub nodepool: String,
    /// Batching window: pods pending this long are provisioned for.
    #[serde(default = "d_batch")]
    pub batch_s: f64,
    #[serde(default)]
    pub launch_s: LaunchSpec,
    /// A node is consolidated only this long after its last pod change.
    #[serde(default = "d_consolidate_after")]
    pub consolidate_after_s: f64,
    /// Disruption budget: `N%` of the pool's nodes (rounded up) or `N`.
    #[serde(default = "d_budget")]
    pub budget_nodes: String,
    /// `limits.nodes`.
    #[serde(default = "d_limit")]
    pub limit_nodes: u32,
    /// A launch that fails (insufficient capacity) is noticed and its
    /// NodeClaim removed this long after the attempt.
    #[serde(default = "d_registration")]
    pub launch_failure_s: f64,
}

fn d_median() -> f64 {
    45.0
}
fn d_p99() -> f64 {
    120.0
}

/// Node launch latency: median and 99th percentile, in seconds.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSpec {
    #[serde(default = "d_median")]
    pub median: f64,
    #[serde(default = "d_p99")]
    pub p99: f64,
}

impl Default for LaunchSpec {
    fn default() -> Self {
        LaunchSpec {
            median: d_median(),
            p99: d_p99(),
        }
    }
}

impl KarpenterSpec {
    /// Nodes the budget allows to be disrupted out of `nodes`.
    pub fn budget(&self, nodes: u32) -> u32 {
        match self.budget_nodes.trim().strip_suffix('%') {
            Some(p) => {
                let p: f64 = p.trim().parse().unwrap_or(10.0);
                (f64::from(nodes) * p / 100.0).ceil() as u32
            }
            None => self.budget_nodes.trim().parse().unwrap_or(1),
        }
    }
}

fn d_blip_ms() -> f64 {
    1200.0
}
fn d_zone_interval() -> f64 {
    240.0
}
fn d_restart_gap() -> f64 {
    8.0
}

/// A narrative note at a stream time (`[[note]]`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoteSpec {
    pub at_s: f64,
    pub text: String,
}

/// Benign behaviour a plausibility filter must not flag, or must flag
/// honestly. Every occurrence is recorded in truth as an `event`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Messy {
    /// Per-pod series (`<component>.pod.cpu_pct`, `<component>.pod.errors_total`)
    /// that appear on scale-out and end on scale-in or pod replacement.
    #[serde(default)]
    pub pods: bool,
    /// Scrape times jitter by up to this much after the nominal schedule.
    #[serde(default)]
    pub scrape_jitter_ms: f64,
    /// Network blips per zone agent per hour: the agent stalls and then
    /// flushes its batch late, within normal lag.
    #[serde(default)]
    pub network_blips_per_hour: f64,
    #[serde(default = "d_blip_ms")]
    pub blip_max_ms: f64,
    #[serde(default, rename = "clock_skew")]
    pub clock_skews: Vec<ClockSkewSpec>,
    #[serde(default, rename = "deploy")]
    pub deploys: Vec<DeploySpec>,
    #[serde(default, rename = "scale")]
    pub scales: Vec<ScaleSpec>,
}

/// One agent's clock is off by `offset_ms` from `start_s` until `end_s`
/// (an NTP step, later corrected).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSkewSpec {
    pub zone: String,
    pub offset_ms: f64,
    pub start_s: f64,
    pub end_s: f64,
}

/// Rolling deploy of a component across zones a, b, c, `zone_interval_s`
/// apart: the zone's service process restarts (counters reset to 0, a
/// short gap of up to `restart_gap_s`) and its pods are replaced.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeploySpec {
    pub component: String,
    pub start_s: f64,
    #[serde(default = "d_zone_interval")]
    pub zone_interval_s: f64,
    #[serde(default = "d_restart_gap")]
    pub restart_gap_s: f64,
    pub version: String,
}

/// A routine autoscaler action (positive `by` scales out).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleSpec {
    pub zone: String,
    pub component: String,
    pub at_s: f64,
    pub by: i32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selector {
    /// Series name; `*` matches any run of characters.
    pub name: String,
    /// Zone (`a`, `b`, `c`, `global`); absent matches every zone.
    #[serde(default)]
    pub zone: Option<String>,
}

/// Injector parameters; which apply depends on the hazard.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    /// overflow: `counter_reset` | `exceed_max` | `infinity`;
    /// corrupt: `nan` | `below_min` | `step` | `future_ts` | `bias` (within bounds, by `factor`);
    /// out_of_order: `hold` | `clock_skew`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// too_rapid: samples per second during the burst.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_per_s: Option<f64>,
    /// infrequent: interval multiplier (between infrequent_factor and stale_factor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factor: Option<f64>,
    /// delayed: added path lag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_s: Option<f64>,
    /// out_of_order clock_skew: how far event time is set back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew_s: Option<f64>,
    /// out_of_order: affect one sample in `every`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<u32>,
    /// coordination: value multiplier (unit mismatch, e.g. 0.001 for ms -> s).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// degradation: lag added by the end of the interval (linear ramp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lag_drift_ms: Option<f64>,
    /// degradation: fractional value drift by the end of the interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_drift: Option<f64>,
    /// degradation: drop probability by the end of the interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_rate: Option<f64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InjectionSpec {
    pub hazard: String,
    pub select: Selector,
    pub start_s: f64,
    pub duration_s: f64,
    #[serde(default)]
    pub params: Params,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultSpec {
    /// `zone_failure` (component down), `capacity_loss` (capacity × factor),
    /// `slow_dependency` (latency × factor, no CPU cost), `load_surge` (customer load × factor).
    pub kind: String,
    pub zone: String,
    #[serde(default)]
    pub component: Option<String>,
    pub start_s: f64,
    pub duration_s: f64,
    #[serde(default)]
    pub factor: Option<f64>,
    /// `spot_interruption`: nodes interrupted; `nodepool_limit`: the
    /// lowered `limits.nodes` (default: the nodes there are at the start).
    #[serde(default)]
    pub count: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlSpec {
    pub kind: String,
    pub zone: String,
    pub component: String,
    pub at_s: f64,
    #[serde(default = "d_control_duration")]
    pub duration_s: f64,
}

/// A planned drain: the operator announces `shift_traffic` on `zone.<zone>`
/// (whole zone) or `<component>.<zone>` (one service, whose upstream keeps
/// its traffic and sends it to the other zones), and `restore_traffic` after
/// `duration_s` (never, when absent).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainSpec {
    pub zone: String,
    #[serde(default)]
    pub component: Option<String>,
    pub start_s: f64,
    #[serde(default)]
    pub duration_s: Option<f64>,
    #[serde(default)]
    pub deadline_s: Option<f64>,
    /// Scale the component to zero instead (`scale_to_zero`, restored by
    /// `scale_out`): its series stop reporting while drained.
    #[serde(default)]
    pub scale_to_zero: bool,
}

pub fn secs(s: f64) -> i64 {
    (s * 1e9).round() as i64
}

impl Scenario {
    pub fn load(path: impl AsRef<Path>) -> Result<Scenario, String> {
        let text = std::fs::read_to_string(path.as_ref())
            .map_err(|e| format!("{}: {e}", path.as_ref().display()))?;
        Scenario::parse(&text).map_err(|e| format!("{}: {e}", path.as_ref().display()))
    }

    pub fn parse(text: &str) -> Result<Scenario, String> {
        let s: Scenario = toml::from_str(text).map_err(|e| e.to_string())?;
        s.validate()?;
        Ok(s)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(self.duration_s > 0.0 && self.duration_s < 30.0 * 86400.0) {
            return Err("duration_s must be in (0, 30 days)".into());
        }
        for (i, inj) in self.injections.iter().enumerate() {
            let ctx = format!("injection {i} ({})", inj.hazard);
            if !SENSOR_HAZARDS.contains(&inj.hazard.as_str()) {
                return Err(format!("{ctx}: unknown hazard"));
            }
            if inj.start_s < 0.0 || inj.duration_s <= 0.0 {
                return Err(format!("{ctx}: bad interval"));
            }
            let mode = inj.params.mode.as_deref();
            let ok = match inj.hazard.as_str() {
                "overflow" => matches!(
                    mode,
                    None | Some("counter_reset" | "exceed_max" | "infinity")
                ),
                "corrupt" => matches!(
                    mode,
                    None | Some("nan" | "below_min" | "step" | "future_ts" | "bias")
                ),
                "out_of_order" => matches!(mode, None | Some("hold" | "clock_skew")),
                _ => mode.is_none(),
            };
            if !ok {
                return Err(format!("{ctx}: bad mode {mode:?}"));
            }
            if mode == Some("bias") {
                if let Some(f) = inj.params.factor
                    && !(f.is_finite() && f > 0.0 && f != 1.0)
                {
                    return Err(format!("{ctx}: bias factor must be positive and not 1"));
                }
            } else if let Some(f) = inj.params.factor
                && (f.is_nan() || f <= 1.0)
            {
                return Err(format!("{ctx}: factor must exceed 1"));
            }
            if (inj.hazard == "too_rapid" || inj.hazard == "infrequent")
                && inj.select.name.contains(".log.")
            {
                return Err(format!(
                    "{ctx}: rate injections apply to metric series, not log series"
                ));
            }
        }
        for f in &self.faults {
            let cluster_fault = CLUSTER_FAULTS.contains(&f.kind.as_str());
            if !cluster_fault
                && !matches!(
                    f.kind.as_str(),
                    "zone_failure" | "capacity_loss" | "slow_dependency" | "load_surge"
                )
            {
                return Err(format!("unknown fault kind {}", f.kind));
            }
            if cluster_fault && self.cluster.is_none() {
                return Err(format!("fault {} needs [cluster]", f.kind));
            }
            let needs_karpenter = matches!(
                f.kind.as_str(),
                "launch_failure" | "spot_interruption" | "nodepool_limit"
            );
            if needs_karpenter && self.cluster.as_ref().is_none_or(|c| c.karpenter.is_none()) {
                return Err(format!("fault {} needs [cluster.karpenter]", f.kind));
            }
        }
        if let Some(c) = &self.cluster {
            if !(c.node_cpu > 0.0 && c.pod_cpu > 0.0 && c.pod_cpu <= c.node_cpu) {
                return Err("cluster: need 0 < pod_cpu <= node_cpu".into());
            }
            if !matches!(c.hpa_reads.as_str(), "model" | "telemetry") {
                return Err(format!(
                    "cluster: hpa_reads {} (model or telemetry)",
                    c.hpa_reads
                ));
            }
            if let Some(k) = &c.karpenter {
                if !(k.batch_s > 0.0
                    && k.launch_s.median > 0.0
                    && k.launch_s.p99 >= k.launch_s.median
                    && k.consolidate_after_s >= 0.0
                    && k.launch_failure_s > 0.0)
                {
                    return Err("cluster.karpenter: bad timing".into());
                }
                if k.nodepool.contains('.') || k.nodepool.is_empty() {
                    return Err(
                        "cluster.karpenter: nodepool name must be non-empty without dots".into(),
                    );
                }
                let b = k.budget_nodes.trim();
                if b.strip_suffix('%')
                    .unwrap_or(b)
                    .trim()
                    .parse::<f64>()
                    .is_err()
                {
                    return Err(format!("cluster.karpenter: budget_nodes {b:?}"));
                }
            }
        }
        for d in &self.drains {
            if !["a", "b", "c"].contains(&d.zone.as_str()) {
                return Err(format!("drain: unknown zone {}", d.zone));
            }
            match d.component.as_deref() {
                None | Some("fraud" | "payment") => {}
                Some(c) => {
                    return Err(format!(
                        "drain: component {c} cannot be drained alone (fraud or payment; drain the zone instead)"
                    ));
                }
            }
            if d.scale_to_zero && d.component.is_none() {
                return Err("drain: scale_to_zero needs a component".into());
            }
            if d.start_s < 0.0
                || d.duration_s.is_some_and(|x| x <= 0.0)
                || d.deadline_s.is_some_and(|x| x <= 0.0)
            {
                return Err("drain: bad interval".into());
            }
        }
        for c in &self.controls {
            let cluster = CLUSTER_CONTROL_KINDS.contains(&c.kind.as_str());
            if !CONTROL_KINDS.contains(&c.kind.as_str()) && !cluster {
                return Err(format!("unknown control hazard {}", c.kind));
            }
            if cluster && self.cluster.as_ref().is_none_or(|c| c.karpenter.is_none()) {
                return Err(format!("control {} needs [cluster.karpenter]", c.kind));
            }
        }
        Ok(())
    }
}

/// Glob match with `*` only.
pub fn glob(pattern: &str, s: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == s;
    }
    let mut rest = s;
    for (i, p) in parts.iter().enumerate() {
        if i == 0 {
            match rest.strip_prefix(p) {
                Some(r) => rest = r,
                None => return false,
            }
        } else if i == parts.len() - 1 {
            return rest.ends_with(p);
        } else {
            match rest.find(p) {
                Some(k) => rest = &rest[k + p.len()..],
                None => return false,
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(glob("*.latency_ms", "api.latency_ms"));
        assert!(glob("api.*", "api.log.timeout"));
        assert!(glob("*.log.*", "api.log.timeout"));
        assert!(!glob("*.log.*", "api.latency_ms"));
        assert!(glob("x", "x"));
        assert!(!glob("x", "xy"));
    }
}
