//! One small trait per ruVector capability (ADR 10), so that a crate that
//! does not work for telemetry can be replaced without touching callers.

use std::collections::BTreeMap;

/// Series id (as in the stream formats).
pub type Sid = u64;

/// What the cold path knows about a series from the declared topology.
#[derive(Clone, Debug, PartialEq)]
pub struct SeriesInfo {
    pub id: Sid,
    /// Full metric name, e.g. `payment.latency_ms` (the peer key).
    pub name: String,
    pub component: String,
    pub zone: String,
    /// `gauge`, `counter` or `delta`.
    pub kind: String,
    /// `metric`, `log` or `canary`.
    pub signal: String,
    pub interval_ns: i64,
    pub attrs: BTreeMap<String, String>,
}

impl SeriesInfo {
    /// The component instance this series measures, e.g. `payment.a`.
    pub fn instance(&self) -> String {
        format!("{}.{}", self.component, self.zone)
    }
    pub fn is_gauge(&self) -> bool {
        self.kind == "gauge"
    }
    pub fn is_counter(&self) -> bool {
        self.kind == "counter"
    }
}

/// The declared topology: series measure component instances, and
/// component instances call each other.
pub trait Topology {
    fn add_series(&mut self, s: &SeriesInfo);
    fn remove_series(&mut self, id: Sid);
    /// A relation between component instances (`calls`, `observed_by`, ...).
    fn add_relation(&mut self, from: &str, to: &str, relation: &str);
    /// Other series measuring the same component instance.
    fn colocated(&self, id: Sid) -> Vec<Sid>;
    /// Series measuring instances this one's instance calls or is called by.
    fn adjacent(&self, id: Sid) -> Vec<Sid>;
    /// The same metric of the same component elsewhere (other zones, pods).
    fn peers(&self, id: Sid) -> Vec<Sid>;
    /// Instances that call `instance` (upstream).
    fn callers(&self, instance: &str) -> Vec<String>;
    /// Series measuring `instance` with metric name `name`.
    fn series_of(&self, instance: &str, name: &str) -> Vec<Sid>;
}

/// Disagreement between related measurements. Each node holds a scalar
/// state; each relation has a residual energy `(x_a - x_b)^2`.
pub trait Coherence {
    /// Set (or create) a node's state.
    fn set_state(&mut self, node: Sid, x: f32);
    fn remove(&mut self, node: Sid);
    /// Relate two existing nodes (no-op if either is missing or already related).
    fn relate(&mut self, a: Sid, b: Sid);
    /// Residual energy of every relation, keyed by ordered node pair.
    fn energies(&mut self) -> std::collections::HashMap<(Sid, Sid), f32>;
}

/// How a reported gap relates to an expected one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapVerdict {
    /// Inside an expected stop whose series resumed in time.
    Explained { cause: u64 },
    /// An expected stop that overran its deadline: a real absence.
    Overdue { cause: u64 },
    /// Expected stop still open: decide later.
    Pending,
    /// No expected stop covers it.
    Unexpected,
}

/// Expected gaps (a restart): a stop that should be followed by a resume
/// within a deadline.
pub trait Absence {
    /// `series` is expected to stop at `stop_ns` and resume, each step
    /// within `deadline_ns`, because of event `cause`.
    fn expect(&mut self, series: Sid, stop_ns: i64, deadline_ns: i64, cause: u64);
    /// The hot path reported `series` missing at `gap_ns`.
    fn gap(&mut self, series: Sid, gap_ns: i64);
    /// A sample of `series` arrived at `t`.
    fn observed(&mut self, series: Sid, t: i64);
    /// Judge the gap of `series` reported at `gap_ns`, as of `now`.
    fn judge(&mut self, series: Sid, gap_ns: i64, now: i64) -> GapVerdict;
}

/// Near-duplicate clustering of log and alert templates.
pub trait Clusterer {
    /// Cluster id for a template, creating a cluster if none is close.
    fn assign(&mut self, template: &str) -> u32;
    fn cluster_count(&self) -> usize;
}

/// A baseline awaiting publication, and the evidence behind it.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub series: Sid,
    /// Which baseline (`lag`, `interval`, `value`, `hazard_rate`).
    pub metric: &'static str,
    pub mean: f64,
    pub sigma: f64,
    /// Observations behind it.
    pub n: u32,
    /// Means of the first, middle and last thirds of the observations.
    pub thirds: [f64; 3],
    pub at_ns: i64,
}

/// What the gate returns for an admitted update: a tamper-evident receipt.
#[derive(Clone, Debug, PartialEq)]
pub struct Admission {
    pub sequence: u64,
    pub commitment: [u8; 32],
}

/// Admission of threshold updates before they are published (ADR 14): a
/// minimum-evidence rule, then a witness receipt.
pub trait Gate {
    /// Admit an update, or reject it (`None`) for lack of evidence.
    fn admit(&mut self, e: &Evidence) -> Option<Admission>;
    /// Check a receipt against the witness log.
    fn verify(&self, a: &Admission) -> bool;
    fn admitted(&self) -> u64;
    fn rejected(&self) -> u64;
}

/// Shift detection on a stream of scalar observations against an admitted
/// baseline.
pub trait Drift {
    /// Feed one observation. On an alarm, the direction (`1` up, `-1`
    /// down) and the number of observations since the shift's estimated
    /// onset.
    fn update(&mut self, x: f64) -> Option<(i8, u64)>;
}

/// Labelled memory of multi-signal states (healthy or incident).
pub trait StateMemory {
    /// Store a labelled state observed at `t_ns`.
    fn remember(&mut self, state: &[f32], label: &str, t_ns: i64);
    /// The label of the best match for `state` as of `now_ns`, with its score.
    fn recall(&self, state: &[f32], now_ns: i64) -> Option<(String, f32)>;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// An operator's judgement of a flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judgement {
    Confirm,
    Dismiss,
}

/// Operator feedback: recorded for learning, and turned into a bounded
/// per-series penalty.
pub trait Feedback {
    /// Record a judgement of `flag` on `series`, made at `t_ns`, with the
    /// context (a state vector) the flag was raised in.
    fn record(&mut self, series: Sid, flag: u16, j: Judgement, context: &[f32], t_ns: i64);
    /// Penalty for `series` in `[-1, 1]`: positive after dismissals (raise
    /// thresholds), negative after confirmations (lower them).
    fn penalty(&self, series: Sid) -> f32;
}
