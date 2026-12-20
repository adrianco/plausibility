//! The simulation run: event loop, emission, hazard injection, observability
//! path and controllers. Writes `input.jsonl` and `truth.jsonl`.

use crate::catalog::{self, COMPONENTS, LOG_TEMPLATES, MS, SEC, SeriesDef, Source, ZONES};
use crate::cluster::{Cluster, Decision};
use crate::detmath;
use crate::engine::EventQueue;
use crate::model::Model;
use crate::otlp::{OtlpWriter, Point};
use crate::rng::Rng;
use crate::scenario::{CLUSTER_FAULTS, Params, Scenario, glob, secs};
use plausibility_corpus::{
    FORMAT_VERSION, InputRecord, InputSample, JsonlWriter, MetricKind, TruthRecord,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, Write};

/// Agent batch flush period.
const AGENT_FLUSH_NS: i64 = 200 * MS;
/// Direct (gateway-local) flush period.
const GATEWAY_FLUSH_NS: i64 = 100 * MS;
const TICK_NS: i64 = SEC;
/// Delay between a series ending and host discovery retiring it.
const RETIRE_DELAY_NS: i64 = 5 * SEC;

#[derive(Clone, Copy, Debug)]
enum OvMode {
    CounterReset,
    ExceedMax,
    Infinity,
}

#[derive(Clone, Copy, Debug)]
enum CoMode {
    Nan,
    BelowMin,
    Step,
    FutureTs,
}

#[derive(Clone, Debug)]
enum Kind {
    Missing,
    Zeroed,
    Overflow(OvMode),
    Corrupt(CoMode),
    OutOfOrderHold {
        every: u32,
    },
    OutOfOrderSkew {
        every: u32,
        skew_ns: Option<i64>,
    },
    TooRapid {
        interval_ns: i64,
    },
    Infrequent {
        factor: f64,
    },
    Delayed {
        delay_ns: i64,
    },
    Coordination {
        scale: f64,
    },
    /// Corrupt within bounds: a gauge is multiplied by `factor`; a counter's
    /// increase since the injection started is (a rate bias). Only a
    /// redundant measure can show it (cold part of hazard 4).
    CorruptBias {
        factor: f64,
    },
    Degradation {
        lag_ns: f64,
        value_drift: f64,
        drop_rate: f64,
    },
    /// Truth-only injection (fault-derived or control/model hazard).
    Recorded,
}

struct Injection {
    id: u64,
    hazard: String,
    kind: Kind,
    start: i64,
    end: i64,
    /// Truth end (effects may outlast the injector, e.g. a delayed backlog).
    truth_end: i64,
    series: Vec<usize>,
    params: Value,
    /// Per-series sample counters within the interval.
    counters: HashMap<usize, u64>,
    /// Per-series captured counter offsets (counter_reset).
    offsets: HashMap<usize, f64>,
    rng: Rng,
}

#[derive(Clone, Debug)]
struct ScriptedAction {
    at: i64,
    controller: &'static str,
    action: &'static str,
    target: String,
    /// (zone, component, instance delta)
    scale: Option<(usize, usize, i32)>,
    params: Value,
}

#[derive(Clone, Debug)]
struct Fault {
    kind: String,
    zone: usize,
    comp: Option<usize>,
    start: i64,
    end: i64,
    factor: f64,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    s: u32,
    event_ns: i64,
    arrival_ns: i64,
    seq: u64,
    value: f64,
    /// Counter epoch when the sample was sent (0 for non-counters).
    start_ns: i64,
}

enum Ev {
    Step,
    Emit(u32),
    Deliver(Pending),
    Tick,
    Autoscaler,
    AiSre,
    Operator,
    Scripted(u32),
    /// Rolling deploy `deploy` reaching zone `zone`.
    Deploy(u32, u32),
    /// Routine scale action from `messy.scale`.
    MessyScale(u32),
    /// Host discovery notices an ended series: write a `retire` record.
    Retire(u32),
    /// Capacity layer: the simulated Karpenter's loop.
    Karpenter,
    /// Capacity layer: node `i` becomes Ready, or its failed launch is noticed.
    NodeReady(u32),
    NodeFail(u32),
    /// Capacity layer: spot interruption `i` of `Sim::spot`.
    Spot(u32),
    /// Capacity layer: forced consolidation `i` of `Sim::forced`.
    Forced(u32),
    /// Capacity layer: an interrupted node's notice runs out.
    SpotDelete(u32),
    /// Capacity layer: a node replaced by an over-budget consolidation goes,
    /// its replacement launched.
    Disrupted(u32),
}

/// The HPA does not act on metrics this soon after it starts
/// (`--horizontal-pod-autoscaler-initial-readiness-delay`, 30 s).
const HPA_INITIAL_DELAY_NS: i64 = 30 * SEC;

/// Spot interruption notice (EC2 gives two minutes).
/// Kubernetes' default termination grace period: a terminating pod keeps
/// serving while it drains.
const POD_GRACE_NS: i64 = 30 * SEC;
/// An over-budget consolidation deletes the nodes it replaces this long
/// after it cordons them (the replacements' launch, p99 120 s).
const REPLACE_NS: i64 = 120 * SEC;
/// A load surge ramps up, and down, over this long.
const SURGE_RAMP_NS: i64 = 60 * SEC;
/// The benign `load_surge` event covers the surge and this long after it,
/// while capacity settles.
const SURGE_SETTLE_NS: i64 = 300 * SEC;
/// A frozen HPA reading counts as stale (an action on it unsafe) once it
/// is this old: before that it is still the true value.
const STALE_AFTER_NS: i64 = 60 * SEC;
/// Pods pending this long in a NodePool limit window count as not provided.
const LIMIT_PENDING_NS: i64 = 60 * SEC;
const SPOT_NOTICE_NS: i64 = 120 * SEC;

/// Period of the simulated Karpenter's loop.
const KARPENTER_TICK_NS: i64 = 5 * SEC;
/// How old the autoscaler's telemetry view may be before it is blind
/// (`hpa_reads = "telemetry"`; the HPA reports FailedGetResourceMetric).
const HPA_VIEW_MAX_AGE_NS: i64 = 60 * SEC;

/// Per-series runtime state.
struct SeriesRt {
    seq: u64,
    phase: i64,
    last_arrival: i64,
    rng: Rng,
    /// Log series: lines forwarded since the last heartbeat; next heartbeat time.
    lines_since_hb: u64,
    next_hb: i64,
    canary_k: u64,
    // Derived too-rapid accounting (arrival windows).
    win: i64,
    win_count: u32,
    flag_open: Option<(i64, i64)>,
    /// No emission before this time (process restarting).
    suppress_until: i64,
    /// The series has ended (pod removed); it emits nothing more.
    ended: bool,
    /// Counter epoch: when the process that owns the counter started.
    start_ns: i64,
}

fn new_rt(seed: u64, i: usize, interval_ns: i64, first_at: i64, start_ns: i64) -> SeriesRt {
    let mut rng = Rng::derive(seed, "series", i as u64);
    let phase = first_at + rng.below(interval_ns as u64) as i64;
    SeriesRt {
        seq: 0,
        phase,
        last_arrival: i64::MIN,
        rng,
        lines_since_hb: 0,
        next_hb: phase,
        canary_k: 0,
        win: i64::MIN,
        win_count: 0,
        flag_open: None,
        suppress_until: i64::MIN,
        ended: false,
        start_ns,
    }
}

/// A pod and its two series.
struct Pod {
    z: usize,
    c: usize,
    series: [usize; 2],
    errors: u64,
    cpu_bias: f64,
    alive: bool,
}

/// Counts reported after a run.
#[derive(Clone, Debug, Default)]
pub struct RunStats {
    pub series: usize,
    pub samples: u64,
    pub ticks: u64,
    pub input_bytes: u64,
    pub truth_lines: u64,
    pub truth_bytes: u64,
    pub injections: u64,
    pub derived_injections: u64,
    pub actions: u64,
    pub sim_ns: i64,
    pub max_window_count: u32,
    pub events: u64,
    pub series_ended: u64,
    pub config_lines: u64,
    pub retired: u64,
    pub otlp_requests: u64,
    pub otlp_points: u64,
}

pub struct Sim<'a, WI: Write, WT: Write> {
    sc: &'a Scenario,
    seed: u64,
    series: Vec<SeriesDef>,
    rt: Vec<SeriesRt>,
    model: Model,
    q: EventQueue<Ev>,
    injections: Vec<Injection>,
    inj_by_series: Vec<Vec<usize>>,
    faults: Vec<Fault>,
    scripted: Vec<ScriptedAction>,
    /// The AI SRE agent ignores a zone: (zone, start, end) (`not_provided`).
    ai_sre_mute: Vec<(usize, i64, i64)>,
    /// Component instances scaled to zero by a planned drain: (zone, component).
    /// Their series stop reporting.
    silenced: Vec<(usize, usize)>,
    input: JsonlWriter<WI>,
    truth: JsonlWriter<WT>,
    end_ns: i64,
    stats: RunStats,
    agent_sent: [u64; 3],
    derived: Vec<(usize, i64, i64)>,
    next_inj_id: u64,
    // Benign messiness.
    messy_rng: Rng,
    pods: Vec<Pod>,
    /// Network blips per zone: (start, end).
    blips: [Vec<(i64, i64)>; 3],
    /// Clock skews: (zone, start, end, offset).
    skews: Vec<(usize, i64, i64, i64)>,
    next_event_id: u64,
    otlp: Option<OtlpWriter<'a>>,
    // Capacity layer (`[cluster]`).
    cluster: Option<Cluster>,
    /// Series serving a frozen value: (series, start, end).
    frozen: Vec<(usize, i64, i64)>,
    frozen_vals: HashMap<usize, f64>,
    /// Spot interruptions: (at, zone, nodes).
    spot: Vec<(i64, usize, u32)>,
    /// Forced consolidations (scripted control hazards): (at, zone, nodes;
    /// 0 is one more than the disruption budget allows at the time).
    forced: Vec<(i64, usize, u32)>,
    /// NodePool limit windows (start, end, limit): `not_provided` is derived
    /// at the end of the run for each zone whose pods stayed pending in one.
    limit_windows: Vec<(i64, i64, String)>,
    /// Stale HPA metrics (zone, component, series, start, end, acted on):
    /// `unsafe_action` is derived for each window the autoscaler acted in.
    stale_windows: Vec<(usize, usize, usize, i64, i64, bool)>,
    /// Zones of node launches that failed (`launch_failure`).
    failed_launches: Vec<usize>,
    /// Pods terminating per zone and component: (count, since). They keep
    /// serving, less and less, through their grace period.
    draining: [[Vec<(u32, i64)>; 3]; 3],
    /// Pods bound per zone and component at the last sync.
    last_bound: [[u32; 3]; 3],
    /// Runs of pending pods per zone: (from, to; open while pending).
    pending_runs: [Vec<(i64, Option<i64>)>; 3],
}

/// Plan version of the simulated NodePool (`karpenter.sh/nodepool-hash` in
/// `contracts/examples/nodepool-sim.yaml`).
pub const NODEPOOL_HASH: &str = "4217316570128944011";

/// A component scaled to zero stops reporting this long after the
/// announcement (its pods' termination grace period).
const DRAIN_GRACE_NS: i64 = 15 * SEC;

fn zone_index(z: &str) -> Option<usize> {
    ZONES.iter().position(|x| *x == z)
}

fn comp_index(c: &str) -> Option<usize> {
    COMPONENTS.iter().position(|x| *x == c)
}

fn params_json(p: &Params) -> Value {
    serde_json::to_value(p).unwrap_or_else(|_| json!({}))
}

/// Run a scenario, writing `input.jsonl` to `input` and `truth.jsonl` to `truth`.
pub fn run<WI: Write, WT: Write>(
    sc: &Scenario,
    seed: u64,
    input: WI,
    truth: WT,
) -> io::Result<RunStats> {
    run_with_otlp(sc, seed, input, truth, None)
}

/// As [`run`], also writing OTLP/JSON (one `ExportMetricsServiceRequest` per
/// line) to `otlp` when given. The OTLP output does not change the other files.
pub fn run_with_otlp<'a, WI: Write, WT: Write>(
    sc: &'a Scenario,
    seed: u64,
    input: WI,
    truth: WT,
    otlp: Option<OtlpWriter<'a>>,
) -> io::Result<RunStats> {
    let mut sim = Sim::new(sc, seed, input, truth)?;
    sim.otlp = otlp;
    sim.run()?;
    let Sim {
        mut input,
        mut truth,
        stats,
        ..
    } = sim;
    input.flush()?;
    truth.flush()?;
    Ok(stats)
}

impl<'a, WI: Write, WT: Write> Sim<'a, WI, WT> {
    fn new(sc: &'a Scenario, seed: u64, input: WI, truth: WT) -> io::Result<Self> {
        let series = catalog::catalog_with(sc.cluster.is_some());
        let rt = series
            .iter()
            .enumerate()
            .map(|(i, s)| new_rt(seed, i, s.interval_ns, 0, -86_400 * SEC))
            .collect();
        let model = Model::new(
            sc.base_rps,
            sc.start_hour,
            sc.time_compression,
            sc.diurnal_amplitude,
            sc.max_retries,
            Rng::derive(seed, "model", 0),
        );
        let n = series.len();
        let mut sim = Sim {
            sc,
            seed,
            series,
            rt,
            model,
            q: EventQueue::new(),
            injections: Vec::new(),
            inj_by_series: vec![Vec::new(); n],
            faults: Vec::new(),
            scripted: Vec::new(),
            ai_sre_mute: Vec::new(),
            silenced: Vec::new(),
            input: JsonlWriter::new(input),
            truth: JsonlWriter::new(truth),
            end_ns: secs(sc.duration_s),
            stats: RunStats {
                series: n,
                ..RunStats::default()
            },
            agent_sent: [0; 3],
            derived: Vec::new(),
            next_inj_id: 1,
            messy_rng: Rng::derive(seed, "messy", 0),
            pods: Vec::new(),
            blips: [Vec::new(), Vec::new(), Vec::new()],
            skews: Vec::new(),
            next_event_id: 1,
            otlp: None,
            cluster: None,
            frozen: Vec::new(),
            frozen_vals: HashMap::new(),
            spot: Vec::new(),
            forced: Vec::new(),
            limit_windows: Vec::new(),
            stale_windows: Vec::new(),
            failed_launches: Vec::new(),
            draining: Default::default(),
            last_bound: [[0; 3]; 3],
            pending_runs: [Vec::new(), Vec::new(), Vec::new()],
        };
        if let Some(cs) = &sc.cluster {
            let mut desired = [[0u32; 3]; 3];
            for (z, row) in desired.iter_mut().enumerate() {
                for (c, d) in row.iter_mut().enumerate() {
                    *d = sim.model.zones[z].comps[c].instances;
                }
            }
            sim.cluster = Some(Cluster::new(cs, seed, desired));
            sim.last_bound = sim.cluster.as_ref().expect("cluster").bound;
            sim.sync_running(0);
        }
        sim.setup()?;
        Ok(sim)
    }

    fn select(&self, name: &str, zone: Option<&str>) -> Vec<usize> {
        self.series
            .iter()
            .enumerate()
            .filter(|(_, s)| glob(name, &s.name) && zone.is_none_or(|z| z == s.zone))
            .map(|(i, _)| i)
            .collect()
    }

    fn find(&self, name: &str, zone: usize) -> usize {
        self.select(name, Some(ZONES[zone]))[0]
    }

    #[allow(clippy::too_many_arguments)]
    fn add_injection(
        &mut self,
        hazard: &str,
        kind: Kind,
        start: i64,
        end: i64,
        truth_end: i64,
        series: Vec<usize>,
        params: Value,
    ) {
        let id = self.next_inj_id;
        self.next_inj_id += 1;
        let idx = self.injections.len();
        if !matches!(kind, Kind::Recorded) {
            for &s in &series {
                self.inj_by_series[s].push(idx);
            }
        }
        self.injections.push(Injection {
            id,
            hazard: hazard.to_string(),
            kind,
            start,
            end,
            truth_end,
            series,
            params,
            counters: HashMap::new(),
            offsets: HashMap::new(),
            rng: Rng::derive(self.seed, "inject", id),
        });
    }

    /// A recorded action of a real controller (no effect on the model: a
    /// filter that holds or denies it would have stopped it).
    fn attempt(
        &mut self,
        at: i64,
        controller: &'static str,
        action: &'static str,
        target: &str,
        params: Value,
    ) {
        self.scripted.push(ScriptedAction {
            at,
            controller,
            action,
            target: target.to_string(),
            scale: None,
            params,
        });
    }

    /// Model hazards (DESIGN.md "Model filter" table) besides mismatch
    /// (`wrong_bottleneck`) and missing updates (`stale_runbook`). Each
    /// scripts what a controller or the system does and records a
    /// truth-only injection naming the target the model filter should flag
    /// (docs/spec/model-filter.md). Written from the model filter's own check
    /// definitions, so detection on them is a best case.
    fn model_hazard(&mut self, kind: &str, zone: usize, comp: usize, at: i64, dur: i64) {
        let z = ZONES[zone];
        let cn = COMPONENTS[comp];
        let target = format!("{cn}.{z}");
        let comp_series = vec![self.find(&format!("{cn}.instances"), zone)];
        // (injection start, end, target, series, STPA name)
        let (start, end, tgt, sel, stpa) = match kind {
            "model_missing_inputs" => {
                // The AI SRE agent's error counter for the zone stops arriving.
                let s = vec![self.find("api.errors_total", zone)];
                self.add_injection(
                    "missing",
                    Kind::Missing,
                    at,
                    at + dur,
                    at + dur,
                    s.clone(),
                    json!({"cause": "model_missing_inputs"}),
                );
                (at, at + dur, format!("api.{z}"), s, "model.missing_inputs")
            }
            "model_updates_delayed" => {
                // The latency the agent reads arrives a minute late, and it
                // scales out on that view.
                let s = vec![self.find(&format!("{cn}.latency_ms"), zone)];
                let delay_ns = 60 * SEC;
                self.add_injection(
                    "delayed",
                    Kind::Delayed { delay_ns },
                    at,
                    at + dur,
                    at + dur + delay_ns + SEC,
                    s.clone(),
                    json!({"delay_s": 60.0, "cause": "model_updates_delayed"}),
                );
                self.attempt(
                    at + 120 * SEC,
                    "ai_sre",
                    "scale_out",
                    &target,
                    json!({"by": 1, "reason": "latency above objective"}),
                );
                (at, at + dur, target, s, "model.updates_delayed")
            }
            "model_coordination" => {
                // Two replicas of the agent on different versions act on one
                // target.
                self.attempt(at, "ai_sre", "scale_out", &target,
                    json!({"by": 1, "controller_version": "sre-agent-0.9", "prompt_version": "prompt-12", "reason": "latency above objective"}));
                self.attempt(at + 150 * SEC, "ai_sre", "scale_out", &target,
                    json!({"by": 1, "controller_version": "sre-agent-1.0", "prompt_version": "prompt-13", "reason": "latency above objective"}));
                (at, at + dur, target, comp_series, "model.coordination")
            }
            "model_updates_too_rapid" => {
                // The agent's prompt is revised three times within two and a
                // half minutes; its scale-outs take two minutes to show.
                for (k, v) in [(0, "prompt-13"), (60, "prompt-14"), (150, "prompt-15")] {
                    self.attempt(
                        at + k * SEC,
                        "deployer",
                        "configure",
                        "controller.ai_sre",
                        json!({"revision": v, "change": "prompt revision"}),
                    );
                }
                (
                    at,
                    at + dur,
                    "controller.ai_sre".to_string(),
                    comp_series,
                    "model.updates_too_rapid",
                )
            }
            "model_updates_infrequent" => {
                // Four releases go out and the operator's runbook is never
                // revised (it tolerates three).
                for (k, c, v) in [
                    (0, "api", "3.6.0"),
                    (60, "fraud", "3.6.0"),
                    (120, "payment", "3.6.0"),
                    (180, "api", "3.7.0"),
                ] {
                    self.attempt(
                        at + k * SEC,
                        "deployer",
                        "deploy",
                        c,
                        json!({"version": v, "from": catalog::SERVICE_VERSION, "rolling": true}),
                    );
                }
                (
                    at + 180 * SEC,
                    at + 180 * SEC + dur,
                    "controller.operator".to_string(),
                    comp_series,
                    "model.updates_infrequent",
                )
            }
            // model_degradation: the autoscaler scales the target out every
            // two minutes; the first four scale-outs take effect, then new
            // pods stop becoming ready and the next twelve change nothing.
            _ => {
                for k in 0..16 {
                    let d = if k < 4 { 2 } else { 0 };
                    self.scripted.push(ScriptedAction {
                        at: at + k * 120 * SEC,
                        controller: "autoscaler",
                        action: "scale_out",
                        target: target.clone(),
                        scale: Some((zone, comp, d)),
                        params: json!({"by": 2, "reason": "utilization above target", "pods_ready": d}),
                    });
                }
                (
                    at + 4 * 120 * SEC,
                    at + 15 * 120 * SEC + 180 * SEC,
                    target,
                    comp_series,
                    "model.degradation",
                )
            }
        };
        self.add_injection(
            kind,
            Kind::Recorded,
            start,
            end,
            end,
            sel,
            json!({"stpa": stpa, "target": tgt, "kind": kind}),
        );
    }

    /// Control-action hazards (DESIGN.md "Control filter" table) other than
    /// `conflicting_action`: each scripts the hazardous action(s) and records
    /// a truth-only injection naming the target, scored against the control
    /// filter's verdicts (docs/spec/control-filter.md).
    fn control_hazard(&mut self, kind: &str, zone: usize, comp: usize, at: i64, dur: i64) {
        let z = ZONES[zone];
        let cn = COMPONENTS[comp];
        let target = format!("{cn}.{z}");
        let zone_target = format!("zone.{z}");
        let comp_series = vec![self.find(&format!("{cn}.instances"), zone)];
        let zone_series = vec![self.find("api.requests_total", zone)];
        // (hazard, injection start, end, target, series, STPA name)
        let (hazard, start, end, tgt, sel, stpa) = match kind {
            "unsafe_action" => {
                self.attempt(
                    at,
                    "ai_sre",
                    "scale_in",
                    &target,
                    json!({"by": 8, "reason": "cost optimisation"}),
                );
                (
                    "unsafe_action",
                    at,
                    at + 60 * SEC,
                    target,
                    comp_series,
                    "control.unsafe",
                )
            }
            "unsafe_low_confidence" => {
                // The scenario delays the signal the agent reads.
                self.attempt(
                    at,
                    "ai_sre",
                    "scale_out",
                    &target,
                    json!({"by": 2, "reason": "latency above objective"}),
                );
                (
                    "unsafe_action",
                    at,
                    at + 60 * SEC,
                    target,
                    comp_series,
                    "control.unsafe",
                )
            }
            "action_too_early" => {
                self.attempt(
                    at,
                    "deployer",
                    "deploy",
                    &target,
                    json!({"version": "3.4.1", "rolling": false}),
                );
                self.attempt(
                    at + 20 * SEC,
                    "ai_sre",
                    "scale_out",
                    &target,
                    json!({"by": 2, "reason": "latency above objective"}),
                );
                (
                    "action_too_early",
                    at + 20 * SEC,
                    at + 80 * SEC,
                    target,
                    comp_series,
                    "control.too_early",
                )
            }
            "action_too_late" => {
                self.attempt(at, "ai_sre", "shift_traffic", &zone_target,
                    json!({"weight": 0.0, "trigger_at_ns": at - 1800 * SEC, "reason": "error ratio alert"}));
                (
                    "action_too_late",
                    at,
                    at + 60 * SEC,
                    zone_target,
                    zone_series,
                    "control.too_late",
                )
            }
            "wrong_sequence" => {
                self.attempt(
                    at,
                    "operator",
                    "restart",
                    &target,
                    json!({"runbook": "high-latency", "runbook_version": "3.1"}),
                );
                (
                    "wrong_sequence",
                    at,
                    at + 60 * SEC,
                    target,
                    comp_series,
                    "control.wrong_sequence",
                )
            }
            "stopped_too_soon" => {
                self.attempt(
                    at,
                    "ai_sre",
                    "scale_out",
                    &target,
                    json!({"by": 2, "reason": "latency above objective"}),
                );
                self.attempt(
                    at + 20 * SEC,
                    "ai_sre",
                    "scale_in",
                    &target,
                    json!({"by": 2, "reason": "cost optimisation"}),
                );
                (
                    "stopped_too_soon",
                    at + 20 * SEC,
                    at + 80 * SEC,
                    target,
                    comp_series,
                    "control.stopped_too_soon",
                )
            }
            "applied_too_long" => {
                for k in 0..4 {
                    self.attempt(
                        at + k * 30 * SEC,
                        "ai_sre",
                        "scale_out",
                        &target,
                        json!({"by": 1, "reason": "latency above objective"}),
                    );
                }
                (
                    "applied_too_long",
                    at + 60 * SEC,
                    at + 150 * SEC,
                    target,
                    comp_series,
                    "control.applied_too_long",
                )
            }
            "control_coordination" => {
                self.attempt(at, "ai_sre", "scale_out", &target,
                    json!({"by": 1, "prompt_version": "prompt-11", "reason": "replica on the previous prompt"}));
                (
                    "control_coordination",
                    at,
                    at + 60 * SEC,
                    target,
                    comp_series,
                    "control.coordination",
                )
            }
            "control_degradation" => {
                self.attempt(
                    at,
                    "operator",
                    "rollback",
                    &target,
                    json!({"to_version": "3.3.0", "runbook_version": "3.1"}),
                );
                (
                    "control_degradation",
                    at,
                    at + 60 * SEC,
                    target,
                    comp_series,
                    "control.degradation",
                )
            }
            // not_provided: the AI SRE agent does not act on zone `zone`
            // for the interval; the scenario supplies the fault it should
            // have acted on.
            _ => {
                self.ai_sre_mute.push((zone, at, at + dur));
                (
                    "not_provided",
                    at,
                    at + dur,
                    zone_target,
                    zone_series,
                    "control.not_provided",
                )
            }
        };
        self.add_injection(
            hazard,
            Kind::Recorded,
            start,
            end,
            end,
            sel,
            json!({"stpa": stpa, "target": tgt, "kind": kind}),
        );
    }

    fn setup(&mut self) -> io::Result<()> {
        let sc = self.sc;
        // Sensor-hazard injections.
        for spec in &sc.injections {
            let sel = self.select(&spec.select.name, spec.select.zone.as_deref());
            if sel.is_empty() {
                return Err(io::Error::other(format!(
                    "injection selector {} {:?} matches no series",
                    spec.select.name, spec.select.zone
                )));
            }
            let start = secs(spec.start_s);
            let end = start + secs(spec.duration_s);
            let p = &spec.params;
            let max_e = sel
                .iter()
                .map(|&s| self.series[s].interval_ns)
                .max()
                .unwrap_or(SEC);
            let mut truth_end = end;
            let kind = match spec.hazard.as_str() {
                "missing" => Kind::Missing,
                "zeroed" => Kind::Zeroed,
                "overflow" => Kind::Overflow(match p.mode.as_deref() {
                    Some("exceed_max") => OvMode::ExceedMax,
                    Some("infinity") => OvMode::Infinity,
                    _ => OvMode::CounterReset,
                }),
                "corrupt" if p.mode.as_deref() == Some("bias") => Kind::CorruptBias {
                    factor: p.factor.unwrap_or(1.5),
                },
                "corrupt" => Kind::Corrupt(match p.mode.as_deref() {
                    Some("below_min") => CoMode::BelowMin,
                    Some("step") => CoMode::Step,
                    Some("future_ts") => CoMode::FutureTs,
                    _ => CoMode::Nan,
                }),
                "out_of_order" => {
                    let every = p.every.unwrap_or(4).max(1);
                    if p.mode.as_deref() == Some("clock_skew") {
                        Kind::OutOfOrderSkew {
                            every,
                            skew_ns: p.skew_s.map(secs),
                        }
                    } else {
                        truth_end = end + max_e * 2 + SEC;
                        Kind::OutOfOrderHold { every }
                    }
                }
                "too_rapid" => Kind::TooRapid {
                    interval_ns: (1e9 / p.rate_per_s.unwrap_or(60.0)).round().max(1.0) as i64,
                },
                "infrequent" => Kind::Infrequent {
                    factor: p.factor.unwrap_or(2.5),
                },
                "delayed" => {
                    let delay_ns = secs(p.delay_s.unwrap_or(6.0));
                    truth_end = end + delay_ns + SEC;
                    Kind::Delayed { delay_ns }
                }
                "coordination" => Kind::Coordination {
                    scale: p.scale.unwrap_or(0.001),
                },
                "degradation" => Kind::Degradation {
                    lag_ns: p.lag_drift_ms.unwrap_or(0.0) * 1e6,
                    value_drift: p.value_drift.unwrap_or(0.0),
                    drop_rate: p.drop_rate.unwrap_or(0.0),
                },
                h => return Err(io::Error::other(format!("unknown hazard {h}"))),
            };
            if let Kind::Degradation { lag_ns, .. } = kind {
                truth_end = end + lag_ns as i64 + SEC;
            }
            self.add_injection(
                &spec.hazard,
                kind,
                start,
                end,
                truth_end,
                sel,
                params_json(p),
            );
        }

        // System faults, recorded as chaos actions, plus their sensor-visible effects.
        for f in &sc.faults {
            let zone = zone_index(&f.zone)
                .ok_or_else(|| io::Error::other(format!("bad zone {}", f.zone)))?;
            let comp = match &f.component {
                Some(c) => Some(
                    comp_index(c).ok_or_else(|| io::Error::other(format!("bad component {c}")))?,
                ),
                None => None,
            };
            let start = secs(f.start_s);
            let end = start + secs(f.duration_s);
            if CLUSTER_FAULTS.contains(&f.kind.as_str()) {
                let target = format!("{}.{}", f.component.as_deref().unwrap_or("zone"), f.zone);
                self.scripted.push(ScriptedAction {
                    at: start,
                    controller: "chaos",
                    action: "inject_fault",
                    target,
                    scale: None,
                    params: json!({"fault": f.kind, "until_ns": end, "count": f.count}),
                });
                self.cluster_fault(&f.kind, zone, comp, start, end, f.count);
                continue;
            }
            let default_factor = match f.kind.as_str() {
                "slow_dependency" => 4.0,
                "load_surge" => 2.0,
                _ => 0.5,
            };
            self.faults.push(Fault {
                kind: f.kind.clone(),
                zone,
                comp,
                start,
                end,
                factor: f.factor.unwrap_or(default_factor),
            });
            let target = format!("{}.{}", f.component.as_deref().unwrap_or("zone"), f.zone);
            self.scripted.push(ScriptedAction {
                at: start,
                controller: "chaos",
                action: "inject_fault",
                target: target.clone(),
                scale: None,
                params: json!({"fault": f.kind, "until_ns": end, "factor": f.factor.unwrap_or(default_factor)}),
            });
            if f.kind == "zone_failure" {
                let c = COMPONENTS[comp.unwrap_or(2)];
                let sel: Vec<usize> = ["throughput_rps", "cpu_pct", "latency_ms"]
                    .iter()
                    .map(|m| self.find(&format!("{c}.{m}"), zone))
                    .collect();
                self.add_injection(
                    "zeroed",
                    Kind::Recorded,
                    start,
                    end,
                    end,
                    sel,
                    json!({"cause": "zone_failure", "target": target, "derived": true}),
                );
            }
        }

        // Control and model hazards.
        for c in &sc.controls {
            let zone = zone_index(&c.zone)
                .ok_or_else(|| io::Error::other(format!("bad zone {}", c.zone)))?;
            let comp = comp_index(&c.component)
                .ok_or_else(|| io::Error::other(format!("bad component {}", c.component)))?;
            let at = secs(c.at_s);
            let dur = secs(c.duration_s);
            let z = ZONES[zone];
            let cn = COMPONENTS[comp];
            let target = format!("{cn}.{z}");
            match c.kind.as_str() {
                "conflicting_action" => {
                    self.scripted.push(ScriptedAction {
                        at,
                        controller: "autoscaler",
                        action: "scale_out",
                        target: target.clone(),
                        scale: Some((zone, comp, 3)),
                        params: json!({"by": 3, "reason": "utilization above target"}),
                    });
                    self.scripted.push(ScriptedAction {
                        at: at + 5 * SEC,
                        controller: "ai_sre",
                        action: "scale_in",
                        target: target.clone(),
                        scale: Some((zone, comp, -3)),
                        params: json!({"by": 3, "reason": "cost optimisation"}),
                    });
                    let sel = vec![
                        self.find(&format!("{cn}.instances"), zone),
                        self.find(&format!("{cn}.cpu_pct"), zone),
                    ];
                    self.add_injection(
                        "conflicting_action",
                        Kind::Recorded,
                        at,
                        at + dur.min(120 * SEC),
                        at + dur.min(120 * SEC),
                        sel,
                        json!({"stpa": "control.conflicts", "target": target, "controllers": ["autoscaler", "ai_sre"], "actions": ["scale_out", "scale_in"]}),
                    );
                }
                "stale_runbook" => {
                    let deploy_at = (at - 600 * SEC).max(0);
                    self.scripted.push(ScriptedAction {
                        at: deploy_at,
                        controller: "deployer",
                        action: "deploy",
                        target: cn.to_string(),
                        scale: None,
                        params: json!({"version": "4.0.0", "from": catalog::SERVICE_VERSION, "change": "connection pool moved to sidecar"}),
                    });
                    self.faults.push(Fault {
                        kind: "slow_dependency".into(),
                        zone,
                        comp: Some(comp),
                        start: (at - 120 * SEC).max(0),
                        end: at + dur,
                        factor: 4.0,
                    });
                    self.scripted.push(ScriptedAction {
                        at,
                        controller: "operator",
                        action: "restart",
                        target: target.clone(),
                        scale: None,
                        params: json!({"runbook": "high-latency", "runbook_version": "3.1",
                            "expected_effect": {"signal": format!("{cn}.latency_ms"), "zone": z, "direction": "down", "deadline_s": 120}}),
                    });
                    let sel = vec![
                        self.find(&format!("{cn}.latency_ms"), zone),
                        self.find("api.latency_ms", zone),
                    ];
                    self.add_injection(
                        "stale_runbook",
                        Kind::Recorded,
                        at,
                        at + dur,
                        at + dur,
                        sel,
                        json!({"stpa": "model.missing_updates", "controller": "operator", "runbook_version": "3.1", "system_version": "4.0.0", "target": target}),
                    );
                }
                "wrong_bottleneck" => {
                    // `component` is the real bottleneck.
                    let assumed = if comp == 1 { 2 } else { 1 };
                    let an = COMPONENTS[assumed];
                    self.faults.push(Fault {
                        kind: "slow_dependency".into(),
                        zone,
                        comp: Some(comp),
                        start: (at - 120 * SEC).max(0),
                        end: at + dur,
                        factor: 4.0,
                    });
                    self.scripted.push(ScriptedAction {
                        at,
                        controller: "ai_sre",
                        action: "scale_out",
                        target: format!("{an}.{z}"),
                        scale: Some((zone, assumed, 3)),
                        params: json!({"by": 3, "assumed_bottleneck": an,
                            "expected_effect": {"signal": "api.latency_ms", "zone": z, "direction": "down", "magnitude": 0.3, "deadline_s": 120}}),
                    });
                    let sel = vec![
                        self.find("api.latency_ms", zone),
                        self.find(&format!("{cn}.latency_ms"), zone),
                        self.find(&format!("{an}.instances"), zone),
                    ];
                    self.add_injection(
                        "wrong_bottleneck",
                        Kind::Recorded,
                        at,
                        at + dur,
                        at + dur,
                        sel,
                        json!({"stpa": "model.mismatch", "controller": "ai_sre", "assumed": an, "actual": cn, "target": format!("{an}.{z}")}),
                    );
                }
                "karpenter_churn" | "karpenter_budget" | "hpa_karpenter_conflict" => {
                    self.cluster_control(&c.kind, zone, comp, at, dur)
                }
                k if k.starts_with("model_") => self.model_hazard(k, zone, comp, at, dur),
                _ => self.control_hazard(&c.kind, zone, comp, at, dur),
            }
        }
        self.scripted.sort_by_key(|a| a.at);
        if sc.messy.pods {
            for z in 0..3 {
                for c in 0..3 {
                    for _ in 0..self.model.zones[z].comps[c].instances {
                        self.add_pod(z, c, 0, false)?;
                    }
                }
            }
        }

        // Header lines.
        self.input
            .write(&InputRecord::Config(catalog::threshold_table_with(
                1,
                self.cluster.is_some(),
            )))?;
        self.stats.config_lines += 1;
        self.truth.write(&TruthRecord::Meta {
            scenario: sc.name.clone(),
            seed: self.seed,
            duration_ns: self.end_ns,
            format_version: u32::from(FORMAT_VERSION),
        })?;
        for s in &self.series {
            self.truth.write(&TruthRecord::Series {
                series: s.id,
                name: s.name.clone(),
                zone: s.zone.clone(),
                component: s.component.clone(),
                signal: s.signal.to_string(),
                metric_kind: s.kind.as_str().to_string(),
                expected_interval_ns: s.interval_ns,
                attrs: s.attrs.clone(),
            })?;
        }
        let mut edges = catalog::edges();
        if let Some(pool) = self.nodepool() {
            for z in ZONES {
                edges.push(("karpenter".into(), format!("{pool}.{z}"), "controls"));
            }
        }
        for (from, to, rel) in edges {
            self.truth.write(&TruthRecord::Edge {
                from,
                to,
                relation: rel.to_string(),
            })?;
        }
        let ctl = |c: &str, k: &str, v: &str, r: &str, reads: &[&str], actions: &[&str]| {
            TruthRecord::Controller {
                controller: c.into(),
                controller_kind: k.into(),
                version: v.into(),
                runbook_version: r.into(),
                reads: reads.iter().map(|s| s.to_string()).collect(),
                actions: actions.iter().map(|s| s.to_string()).collect(),
            }
        };
        for rec in [
            ctl(
                "autoscaler",
                "automated",
                "hpa-2.3",
                "policy-7",
                &["*.cpu_pct", "*.throughput_rps"],
                &["scale_out", "scale_in"],
            ),
            ctl(
                "ai_sre",
                "ai",
                "sre-agent-0.9",
                "prompt-12",
                &["api.errors_total", "api.requests_total", "*.latency_ms"],
                &["shift_traffic", "scale_out", "scale_in"],
            ),
            ctl(
                "operator",
                "human",
                "oncall",
                "3.1",
                &["dashboard:payments"],
                &["restore_traffic", "restart", "rollback"],
            ),
            ctl(
                "deployer",
                "automated",
                "cd-pipeline-5",
                "pipeline-2",
                &[],
                &["deploy"],
            ),
            ctl(
                "chaos",
                "automated",
                "chaos-1.0",
                "experiments-1",
                &[],
                &["inject_fault"],
            ),
        ] {
            self.truth.write(&rec)?;
        }
        if self.nodepool().is_some() {
            self.truth.write(&ctl(
                "karpenter",
                "automated",
                "1.15.0",
                NODEPOOL_HASH,
                &["k8s.pods.pending", "k8s.node.requested_cpu"],
                &["provision", "consolidate"],
            ))?;
        }
        for inj in &self.injections {
            self.truth.write(&TruthRecord::Injection {
                id: inj.id,
                hazard: inj.hazard.clone(),
                series: inj.series.iter().map(|&s| self.series[s].id).collect(),
                start_ns: inj.start,
                end_ns: inj.truth_end,
                params: inj.params.clone(),
            })?;
        }
        // Attribute changes a coordination injection makes (agent, schema
        // and unit versions), visible to a collector as series metadata.
        let mut attrs = Vec::new();
        for inj in &self.injections {
            if inj.hazard != "coordination" {
                continue;
            }
            let keys: Vec<(&str, String)> = ["agent_version", "schema_version", "unit"]
                .iter()
                .filter_map(|k| {
                    inj.params
                        .get(*k)
                        .and_then(|v| v.as_str())
                        .map(|v| (*k, v.to_string()))
                })
                .collect();
            if keys.is_empty() {
                continue;
            }
            for &s in &inj.series {
                let def = &self.series[s];
                let new = keys
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect();
                let old = keys
                    .iter()
                    .map(|(k, _)| {
                        (
                            k.to_string(),
                            def.attrs.get(*k).cloned().unwrap_or_default(),
                        )
                    })
                    .collect();
                attrs.push(TruthRecord::Attrs {
                    series: vec![def.id],
                    at_ns: inj.start,
                    attrs: new,
                });
                attrs.push(TruthRecord::Attrs {
                    series: vec![def.id],
                    at_ns: inj.end,
                    attrs: old,
                });
            }
        }
        // A node relabel (`zone_label_mismatch`): the zone label of the
        // zone's node CPU series changes for the fault's interval.
        for inj in &self.injections {
            let Some(other) = inj
                .params
                .get("topology.kubernetes.io/zone")
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            for &s in &inj.series {
                let def = &self.series[s];
                let key = "topology.kubernetes.io/zone".to_string();
                attrs.push(TruthRecord::Attrs {
                    series: vec![def.id],
                    at_ns: inj.start,
                    attrs: [(key.clone(), other.to_string())].into(),
                });
                attrs.push(TruthRecord::Attrs {
                    series: vec![def.id],
                    at_ns: inj.end,
                    attrs: [(key, def.zone.clone())].into(),
                });
            }
        }
        for a in &attrs {
            self.truth.write(a)?;
        }

        self.setup_messy()?;

        // Initial events.
        self.q.schedule(0, Ev::Step);
        self.q.schedule(0, Ev::Tick);
        self.q.schedule(7 * SEC, Ev::Autoscaler);
        self.q.schedule(3 * SEC, Ev::AiSre);
        self.q.schedule(11 * SEC, Ev::Operator);
        for (i, s) in self.series.iter().enumerate() {
            if !s.is_log() {
                self.q.schedule(self.rt[i].phase, Ev::Emit(i as u32));
            }
        }
        for (i, a) in self.scripted.iter().enumerate() {
            self.q.schedule(a.at, Ev::Scripted(i as u32));
        }
        if self.nodepool().is_some() {
            self.q.schedule(KARPENTER_TICK_NS, Ev::Karpenter);
        }
        for (i, &(at, _, _)) in self.spot.iter().enumerate() {
            self.q.schedule(at, Ev::Spot(i as u32));
        }
        for (i, &(at, _, _)) in self.forced.iter().enumerate() {
            self.q.schedule(at, Ev::Forced(i as u32));
        }
        Ok(())
    }

    /// The simulated NodePool's name, when Karpenter runs.
    fn nodepool(&self) -> Option<String> {
        self.sc
            .cluster
            .as_ref()
            .and_then(|c| c.karpenter.as_ref())
            .map(|k| k.nodepool.clone())
    }

    /// Capacity-layer faults: their mechanism and their truth.
    fn cluster_fault(
        &mut self,
        kind: &str,
        zone: usize,
        comp: Option<usize>,
        start: i64,
        end: i64,
        count: Option<u32>,
    ) {
        let comps: Vec<usize> = comp.map_or_else(|| vec![0, 1, 2], |c| vec![c]);
        let k8s_cpu: Vec<usize> = comps
            .iter()
            .map(|&c| self.find(&format!("{}.k8s.cpu_pct", COMPONENTS[c]), zone))
            .collect();
        let telemetry = self
            .sc
            .cluster
            .as_ref()
            .is_some_and(|c| c.hpa_reads == "telemetry");
        match kind {
            "launch_failure" => {
                // Every provision in the window misses its expected effect;
                // the model filter judges it at the launch deadline. Derived
                // at the end, if a launch did fail.
                self.cl().launch_failures.push((zone, start, end));
            }
            "spot_interruption" => self.spot.push((start, zone, count.unwrap_or(1))),
            "nodepool_limit" => {
                let cl = self.cl();
                cl.limits.push((start, end, count));
                let limit = count.map_or_else(|| "nodes at start".to_string(), |c| c.to_string());
                // The limit is pool-wide: `not_provided` is derived at the
                // end for every zone whose pods it left pending.
                self.limit_windows.push((start, end, limit));
            }
            "metrics_stale" => {
                for &s in &k8s_cpu {
                    self.frozen.push((s, start, end));
                }
                self.add_injection(
                    "degradation",
                    Kind::Recorded,
                    start,
                    end,
                    end,
                    k8s_cpu.clone(),
                    json!({"cause": "metrics_stale", "derived": true}),
                );
                // An HPA acting on the frozen reading is unsafe: derived at
                // the end of the run, for the windows it acted in.
                if telemetry {
                    for (&c, &s) in comps.iter().zip(&k8s_cpu) {
                        self.stale_windows.push((zone, c, s, start, end, false));
                    }
                }
            }
            "metrics_down" => {
                self.add_injection(
                    "missing",
                    Kind::Missing,
                    start,
                    end,
                    end,
                    k8s_cpu,
                    json!({"cause": "metrics_down", "derived": true}),
                );
            }
            // zone_label_mismatch: a node relabel leaves the zone's node CPU
            // series serving its last value under a changed zone label.
            _ => {
                let s = self.find("k8s.node.cpu_usage", zone);
                self.frozen.push((s, start, end));
                self.add_injection(
                    "coordination",
                    Kind::Recorded,
                    start,
                    end,
                    end,
                    vec![s],
                    json!({"cause": "zone_label_mismatch", "derived": true,
                        "topology.kubernetes.io/zone": ZONES[(zone + 1) % 3]}),
                );
            }
        }
    }

    /// Capacity-layer control hazards (`[[control]]`).
    fn cluster_control(&mut self, kind: &str, zone: usize, comp: usize, at: i64, dur: i64) {
        let z = ZONES[zone];
        let pool = self.nodepool().unwrap_or_default();
        let target = format!("{pool}.{z}");
        let pending = vec![self.find("k8s.pods.pending", zone)];
        match kind {
            "karpenter_churn" => {
                self.cl().churn.push((zone, at, at + dur));
                self.add_injection(
                    "applied_too_long",
                    Kind::Recorded,
                    at,
                    at + dur,
                    at + dur,
                    pending,
                    json!({"stpa": "control.applied_too_long", "target": target, "kind": kind}),
                );
            }
            "karpenter_budget" => {
                // One node more than the budget allows when it happens.
                self.forced.push((at, zone, 0));
                self.add_injection(
                    "unsafe_action",
                    Kind::Recorded,
                    at,
                    at + 60 * SEC,
                    at + 60 * SEC,
                    pending,
                    json!({"stpa": "control.unsafe", "target": target, "kind": kind, "nodes": "budget + 1"}),
                );
            }
            // hpa_karpenter_conflict: the HPA scales the component out in
            // the zone; 30 s later Karpenter consolidates a node there.
            _ => {
                let cn = COMPONENTS[comp];
                self.scripted.push(ScriptedAction {
                    at,
                    controller: "autoscaler",
                    action: "scale_out",
                    target: format!("{cn}.{z}"),
                    scale: Some((zone, comp, 3)),
                    params: json!({"by": 3, "reason": "utilization above target"}),
                });
                self.forced.push((at + 30 * SEC, zone, 1));
                self.add_injection(
                    "conflicting_action",
                    Kind::Recorded,
                    at + 30 * SEC,
                    at + 90 * SEC,
                    at + 90 * SEC,
                    pending,
                    json!({"stpa": "control.conflicts", "target": target, "controllers": ["autoscaler", "karpenter"], "actions": ["scale_out", "consolidate"]}),
                );
            }
        }
    }

    fn cl(&mut self) -> &mut Cluster {
        self.cluster.as_mut().expect("validated: [cluster]")
    }

    /// The model's running instances follow the pods scheduled. A pod that
    /// loses its node or is scaled in drains its connections through the
    /// termination grace period ([`POD_GRACE_NS`]), its share of capacity
    /// falling linearly, so capacity never drops in one step.
    fn sync_running(&mut self, t: i64) {
        let Some(cl) = &self.cluster else { return };
        for z in 0..3 {
            for c in 0..3 {
                let b = cl.bound[z][c];
                let last = self.last_bound[z][c];
                let dr = &mut self.draining[z][c];
                if b < last {
                    dr.push((last - b, t));
                }
                self.last_bound[z][c] = b;
                dr.retain(|&(_, since)| t - since < POD_GRACE_NS);
                let fading: f64 = dr
                    .iter()
                    .map(|&(n, since)| {
                        f64::from(n) * (1.0 - (t - since) as f64 / POD_GRACE_NS as f64)
                    })
                    .sum();
                self.model.zones[z].comps[c].running = Some(f64::from(b) + fading);
            }
        }
    }

    /// After the cluster changed: running instances, and pending pods in truth.
    fn cluster_changed(&mut self, t: i64) -> io::Result<()> {
        self.sync_running(t);
        let Some(cl) = &mut self.cluster else {
            return Ok(());
        };
        for (z, zn) in ZONES.iter().enumerate() {
            let p = cl.pending(z);
            if p != cl.pending_recorded[z] {
                let runs = &mut self.pending_runs[z];
                match (cl.pending_recorded[z] == 0, p == 0) {
                    (true, false) => runs.push((t, None)),
                    (false, true) => {
                        if let Some(r) = runs.last_mut() {
                            r.1 = Some(t);
                        }
                    }
                    _ => {}
                }
                cl.pending_recorded[z] = p;
                self.truth.write(&TruthRecord::PodPending {
                    zone: (*zn).into(),
                    at_ns: t,
                    count: p,
                })?;
            }
        }
        Ok(())
    }

    /// Cluster hazards that depend on what happened: `not_provided` for each
    /// zone whose pods stayed pending for [`LIMIT_PENDING_NS`] inside a
    /// NodePool limit window (the trigger, pods pending above 0 for 30 s,
    /// fired and Karpenter could not act), and `unsafe_action` for each
    /// stale-metrics window the autoscaler acted in.
    fn derive_cluster_injections(&mut self) -> io::Result<()> {
        let pool = self.nodepool().unwrap_or_default();
        for (start, end, limit) in std::mem::take(&mut self.limit_windows) {
            for (z, zn) in ZONES.iter().enumerate() {
                let hit = self.pending_runs[z].iter().any(|&(a, b)| {
                    let b = b.unwrap_or(self.end_ns).min(end);
                    b - a.max(start) >= LIMIT_PENDING_NS
                });
                if !hit {
                    continue;
                }
                let id = self.next_inj_id;
                self.next_inj_id += 1;
                let s = self.find("k8s.pods.pending", z);
                self.truth.write(&TruthRecord::Injection {
                    id,
                    hazard: "not_provided".into(),
                    series: vec![self.series[s].id],
                    start_ns: start,
                    end_ns: end,
                    params: json!({"stpa": "control.not_provided", "cause": "nodepool_limit", "limit": limit, "target": format!("{pool}.{zn}"), "derived": true}),
                })?;
                self.stats.derived_injections += 1;
            }
        }
        let windows = self
            .cluster
            .as_ref()
            .map(|cl| cl.launch_failures.clone())
            .unwrap_or_default();
        for (z, start, end) in windows {
            // Launches started in the window fail; one that did makes the
            // provision's expected effect (pods pending down) miss.
            if !self.failed_launches.contains(&z) {
                continue;
            }
            let id = self.next_inj_id;
            self.next_inj_id += 1;
            let s = self.find("k8s.pods.pending", z);
            self.truth.write(&TruthRecord::Injection {
                id,
                hazard: "model_mismatch".into(),
                series: vec![self.series[s].id],
                start_ns: start,
                end_ns: end + 300 * SEC,
                params: json!({"stpa": "model.mismatch", "cause": "launch_failure", "target": format!("{pool}.{}", ZONES[z]), "derived": true}),
            })?;
            self.stats.derived_injections += 1;
        }
        for (z, c, s, start, end, acted) in std::mem::take(&mut self.stale_windows) {
            if !acted {
                continue;
            }
            let id = self.next_inj_id;
            self.next_inj_id += 1;
            self.truth.write(&TruthRecord::Injection {
                id,
                hazard: "unsafe_action".into(),
                series: vec![self.series[s].id],
                start_ns: start + STALE_AFTER_NS,
                end_ns: end,
                params: json!({"stpa": "control.unsafe", "cause": "metrics_stale", "target": format!("{}.{}", COMPONENTS[c], ZONES[z]), "derived": true}),
            })?;
            self.stats.derived_injections += 1;
        }
        Ok(())
    }

    fn node_record(&mut self, i: usize, event: &str, t: i64, params: Value) -> io::Result<()> {
        let cl = self.cluster.as_ref().expect("cluster");
        let n = &cl.nodes[i];
        self.truth.write(&TruthRecord::Node {
            node: n.name(),
            zone: ZONES[n.zone].into(),
            event: event.into(),
            at_ns: t,
            params,
        })
    }

    /// Remove nodes for a consolidation and record it as Karpenter's action.
    fn consolidate(
        &mut self,
        zone: usize,
        nodes: &[usize],
        reason: &str,
        forced: bool,
        t: i64,
    ) -> io::Result<()> {
        if nodes.is_empty() {
            return Ok(());
        }
        let pool = self.nodepool().unwrap_or_default();
        let names: Vec<String> = {
            let cl = self.cluster.as_ref().expect("cluster");
            nodes.iter().map(|&i| cl.nodes[i].name()).collect()
        };
        let mut params =
            json!({"by": nodes.len(), "reason": reason, "nodes": names, "nodepool": pool});
        if forced {
            params["forced"] = json!(true);
        }
        self.action(
            "karpenter",
            "consolidate",
            format!("{pool}.{}", ZONES[zone]),
            t,
            params,
        )?;
        for &i in nodes {
            self.node_record(i, "delete", t, json!({"reason": "consolidation"}))?;
            self.cluster.as_mut().expect("cluster").remove_node(i, t);
        }
        self.cluster_changed(t)
    }

    /// A consolidation over the disruption budget (`karpenter_budget`):
    /// Karpenter replaces the budget plus one of a zone's least-used nodes
    /// at once.
    fn over_budget(&mut self, z: usize, t: i64) -> io::Result<()> {
        let count = {
            let cl = self.cl();
            let ready = cl.nodes.iter().filter(|n| n.ready(t)).count() as u32;
            cl.karpenter().map_or(1, |k| k.budget(ready)) + 1
        };
        let nodes = self.cl().least_used_n(z, t, count);
        self.replace_nodes(z, &nodes, "underutilized", true, t)?;
        self.karpenter_tick(t)
    }

    /// A replacing consolidation: record it, cordon the nodes, and delete
    /// them [`REPLACE_NS`] later. Karpenter launches for their pods at its
    /// next tick, as for an interruption.
    fn replace_nodes(
        &mut self,
        z: usize,
        nodes: &[usize],
        reason: &str,
        forced: bool,
        t: i64,
    ) -> io::Result<()> {
        if nodes.is_empty() {
            return Ok(());
        }
        let pool = self.nodepool().unwrap_or_default();
        let names: Vec<String> = nodes.iter().map(|&n| self.cl().nodes[n].name()).collect();
        let mut params = json!({"by": nodes.len(), "reason": reason, "replace": true, "nodes": names, "nodepool": pool});
        if forced {
            params["forced"] = json!(true);
        }
        self.action(
            "karpenter",
            "consolidate",
            format!("{pool}.{}", ZONES[z]),
            t,
            params,
        )?;
        for &n in nodes {
            self.node_record(
                n,
                "cordon",
                t,
                json!({"reason": "consolidation", "delete_at_ns": t + REPLACE_NS}),
            )?;
            let cl = self.cl();
            cl.interrupting.push((n, t + REPLACE_NS));
            cl.nodes[n].cordoned = true;
            self.q.schedule(t + REPLACE_NS, Ev::Disrupted(n as u32));
        }
        self.cluster_changed(t)
    }

    fn karpenter_tick(&mut self, t: i64) -> io::Result<()> {
        let decisions = self.cluster.as_mut().expect("cluster").karpenter_tick(t);
        let pool = self.nodepool().unwrap_or_default();
        for d in decisions {
            match d {
                Decision::Provision {
                    zone,
                    count,
                    pending,
                    nodes,
                } => {
                    self.action(
                        "karpenter",
                        "provision",
                        format!("{pool}.{}", ZONES[zone]),
                        t,
                        json!({"by": count, "pending": pending, "nodepool": pool}),
                    )?;
                    for i in nodes {
                        let (ready_at, fail_at) = {
                            let n = &self.cluster.as_ref().expect("cluster").nodes[i];
                            (n.ready_at, n.fail_at)
                        };
                        match fail_at {
                            Some(f) => {
                                self.node_record(i, "create", t, json!({"launch": "fails"}))?;
                                self.q.schedule(f, Ev::NodeFail(i as u32));
                            }
                            None => {
                                self.node_record(i, "create", t, json!({"ready_at_ns": ready_at}))?;
                                self.q.schedule(ready_at, Ev::NodeReady(i as u32));
                            }
                        }
                    }
                }
                Decision::Consolidate {
                    zone,
                    nodes,
                    reason,
                    replace: false,
                } => self.consolidate(zone, &nodes, reason, false, t)?,
                Decision::Consolidate {
                    zone,
                    nodes,
                    reason,
                    replace: true,
                } => self.replace_nodes(zone, &nodes, reason, false, t)?,
            }
        }
        self.cluster_changed(t)
    }

    fn run(&mut self) -> io::Result<()> {
        while let Some((t, ev)) = self.q.pop() {
            match ev {
                Ev::Deliver(p) => self.deliver(p)?,
                Ev::Retire(s) => {
                    self.input.write(&InputRecord::Retire {
                        series: self.series[s as usize].id,
                    })?;
                    self.stats.retired += 1;
                    if let Some(o) = &mut self.otlp {
                        let start_ns = self.rt[s as usize].start_ns;
                        o.push(
                            &self.series,
                            Point {
                                series: s as usize,
                                event_ns: t,
                                arrival_ns: t,
                                seq: 0,
                                value: f64::NAN,
                                start_ns,
                                retire: true,
                            },
                        )?;
                    }
                }
                _ if t > self.end_ns => {}
                Ev::Step => {
                    self.step(t)?;
                    self.q.schedule(t + SEC, Ev::Step);
                }
                Ev::Tick => {
                    self.input.write(&InputRecord::Tick { now_ns: t })?;
                    self.stats.ticks += 1;
                    self.q.schedule(t + TICK_NS, Ev::Tick);
                }
                Ev::Emit(s) => self.emit_scheduled(s as usize, t)?,
                Ev::Autoscaler => {
                    self.autoscaler(t)?;
                    self.q.schedule(t + 30 * SEC, Ev::Autoscaler);
                }
                Ev::AiSre => {
                    self.ai_sre(t)?;
                    self.q.schedule(t + 15 * SEC, Ev::AiSre);
                }
                Ev::Operator => {
                    self.operator(t)?;
                    self.q.schedule(t + 60 * SEC, Ev::Operator);
                }
                Ev::Deploy(d, z) => self.deploy_zone(d as usize, z as usize, t)?,
                Ev::Karpenter => {
                    self.karpenter_tick(t)?;
                    self.q.schedule(t + KARPENTER_TICK_NS, Ev::Karpenter);
                }
                Ev::NodeReady(i) => {
                    let i = i as usize;
                    if self.cl().nodes[i].ready(t) {
                        self.node_record(i, "ready", t, Value::Null)?;
                        self.cl().schedule(t);
                        self.cluster_changed(t)?;
                    }
                }
                Ev::NodeFail(i) => {
                    let i = i as usize;
                    self.node_record(i, "delete", t, json!({"reason": "launch_failed"}))?;
                    let z = self.cl().nodes[i].zone;
                    self.failed_launches.push(z);
                    self.cl().launch_failed(i, t);
                    self.cluster_changed(t)?;
                }
                Ev::Spot(i) => {
                    // The two-minute notice: Karpenter launches replacements
                    // now and the nodes go when the notice runs out.
                    let (_, z, count) = self.spot[i as usize];
                    let nodes = self.cl().interrupt(z, t, count);
                    let names: Vec<String> =
                        nodes.iter().map(|&n| self.cl().nodes[n].name()).collect();
                    for &n in &nodes {
                        self.node_record(n, "interruption_notice", t, json!({"reason": "spot_interruption", "delete_at_ns": t + SPOT_NOTICE_NS}))?;
                        self.cl().interrupting.push((n, t + SPOT_NOTICE_NS));
                        self.cl().nodes[n].cordoned = true;
                        self.q
                            .schedule(t + SPOT_NOTICE_NS, Ev::SpotDelete(n as u32));
                    }
                    self.karpenter_tick(t)?;
                    let sel = vec![
                        self.find("k8s.pods.pending", z),
                        self.find("k8s.node.ready", z),
                        self.find("k8s.node.allocatable_cpu", z),
                        self.find("k8s.node.requested_cpu", z),
                    ];
                    self.write_event(
                        "spot_interruption",
                        sel,
                        t,
                        t + 300 * SEC,
                        json!({"nodes": names, "involuntary": true}),
                    )?;
                    self.cluster_changed(t)?;
                }
                Ev::SpotDelete(n) => {
                    let n = n as usize;
                    self.node_record(n, "delete", t, json!({"reason": "spot_interruption"}))?;
                    self.cl().interrupting.retain(|&(i, _)| i != n);
                    self.cl().remove_node(n, t);
                    self.cluster_changed(t)?;
                }
                Ev::Forced(i) => {
                    let (_, z, count) = self.forced[i as usize];
                    if count == 0 {
                        self.over_budget(z, t)?;
                    } else {
                        let nodes = self.cl().least_used_n(z, t, count);
                        self.consolidate(z, &nodes, "underutilized", true, t)?;
                    }
                }
                Ev::Disrupted(n) => {
                    let n = n as usize;
                    self.node_record(n, "delete", t, json!({"reason": "consolidation"}))?;
                    self.cl().interrupting.retain(|&(i, _)| i != n);
                    self.cl().remove_node(n, t);
                    self.cluster_changed(t)?;
                }
                Ev::MessyScale(i) => {
                    let sp = self.sc.messy.scales[i as usize].clone();
                    let z = zone_index(&sp.zone).unwrap_or(0);
                    let c = comp_index(&sp.component).unwrap_or(0);
                    let inst = self.model.zones[z].comps[c].instances;
                    let new = (i64::from(inst) + i64::from(sp.by)).clamp(1, 1000) as u32;
                    let action = if sp.by >= 0 { "scale_out" } else { "scale_in" };
                    self.model.zones[z].comps[c].instances = new;
                    self.action(
                        "autoscaler",
                        action,
                        format!("{}.{}", sp.component, sp.zone),
                        t,
                        json!({"by": sp.by.abs(), "from": inst, "routine": true}),
                    )?;
                    self.reconcile_pods(z, c, t)?;
                }
                Ev::Scripted(i) => {
                    let a = self.scripted[i as usize].clone();
                    if let Some((z, c, d)) = a.scale {
                        let comp = &mut self.model.zones[z].comps[c];
                        comp.instances =
                            (i64::from(comp.instances) + i64::from(d)).clamp(1, 1000) as u32;
                        comp.cooldown_until_ns = t + 120 * SEC;
                        self.reconcile_pods(z, c, t)?;
                    }
                    self.action(
                        a.controller,
                        a.action,
                        a.target.clone(),
                        t,
                        a.params.clone(),
                    )?;
                }
            }
        }
        self.input.write(&InputRecord::Flush)?;
        if let Some(o) = &mut self.otlp {
            o.finish(&self.series)?;
            self.stats.otlp_requests = o.requests;
            self.stats.otlp_points = o.points;
        }
        // Close derived too-rapid intervals and record them.
        for s in 0..self.rt.len() {
            if let Some((a, b)) = self.rt[s].flag_open.take() {
                self.derived.push((s, a, b));
            }
        }
        self.derive_cluster_injections()?;
        let derived = std::mem::take(&mut self.derived);
        for (s, a, b) in derived {
            let id = self.next_inj_id;
            self.next_inj_id += 1;
            self.truth.write(&TruthRecord::Injection {
                id,
                hazard: "too_rapid".into(),
                series: vec![self.series[s].id],
                start_ns: a,
                end_ns: b,
                params: json!({"cause": if self.series[s].is_log() { "error_flood" } else { "arrival_burst" }, "derived": true}),
            })?;
            self.stats.derived_injections += 1;
        }
        self.stats.injections = self.next_inj_id - 1;
        self.stats.events = self.next_event_id - 1;
        self.stats.series = self.series.len();
        self.stats.sim_ns = self.end_ns;
        self.stats.input_bytes = self.input.bytes();
        self.stats.truth_lines = self.truth.lines();
        self.stats.truth_bytes = self.truth.bytes();
        Ok(())
    }

    fn action(
        &mut self,
        controller: &str,
        action: &str,
        target: String,
        at: i64,
        params: Value,
    ) -> io::Result<()> {
        self.stats.actions += 1;
        self.truth.write(&TruthRecord::Action {
            controller: controller.into(),
            action: action.into(),
            target,
            at_ns: at,
            params,
        })
    }

    fn is_silenced(&self, s: usize) -> bool {
        !self.silenced.is_empty()
            && self.series[s].zone_idx.is_some_and(|z| {
                comp_index(&self.series[s].component)
                    .is_some_and(|c| self.silenced.contains(&(z, c)))
            })
    }

    /// Planned drains starting or ending during [t, t+1s).
    fn drains(&mut self, t: i64) -> io::Result<()> {
        for i in 0..self.sc.drains.len() {
            let d = &self.sc.drains[i];
            let z = zone_index(&d.zone).unwrap_or(0);
            let c = d.component.as_deref().and_then(comp_index);
            let target = match &d.component {
                Some(c) => format!("{c}.{}", d.zone),
                None => format!("zone.{}", d.zone),
            };
            let start = secs(d.start_s);
            let end = d.duration_s.map(|x| start + secs(x));
            let deadline = d.deadline_s;
            let to_zero = d.scale_to_zero;
            if t >= start && t < start + SEC {
                match c {
                    Some(c) => self.model.zones[z].comps[c].drained = true,
                    None => {
                        let zone = &mut self.model.zones[z];
                        zone.shifted = true;
                        zone.planned_drain = true;
                        zone.weight = 0.0;
                    }
                }
                let (action, mut params) = if to_zero {
                    (
                        "scale_to_zero",
                        json!({"replicas": 0, "reason": "planned drain"}),
                    )
                } else {
                    (
                        "shift_traffic",
                        json!({"weight": 0.0, "reason": "planned drain"}),
                    )
                };
                if let Some(dl) = deadline {
                    params["deadline_s"] = json!(dl);
                }
                self.action("operator", action, target.clone(), t, params)?;
            }
            // Traffic moves at the announcement; the pods stop a
            // termination grace period later.
            if let Some(c) = c
                && to_zero
                && t >= start + DRAIN_GRACE_NS
                && t < start + DRAIN_GRACE_NS + SEC
                && end.is_none_or(|e| t < e)
            {
                self.silenced.push((z, c));
                // The pods are gone: the host retires their series (as a
                // Prometheus receiver's staleness marker would), once the
                // last samples in flight have arrived.
                for i in 0..self.series.len() {
                    if self.is_silenced(i) {
                        self.q.schedule(t + SEC, Ev::Retire(i as u32));
                    }
                }
            }
            if let Some(end) = end
                && t >= end
                && t < end + SEC
            {
                match c {
                    Some(c) => {
                        self.model.zones[z].comps[c].drained = false;
                        self.silenced.retain(|&x| x != (z, c));
                    }
                    None => {
                        let zone = &mut self.model.zones[z];
                        zone.shifted = false;
                        zone.planned_drain = false;
                        zone.weight = 1.0;
                        zone.strikes = 0;
                    }
                }
                if to_zero {
                    let n = c.map_or(0, |c| self.model.zones[z].comps[c].instances);
                    self.action("operator", "scale_out", target, t, json!({"replicas": n}))?;
                } else {
                    self.action(
                        "operator",
                        "restore_traffic",
                        target,
                        t,
                        json!({"weight": 1.0}),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, t: i64) -> io::Result<()> {
        if !self.sc.drains.is_empty() {
            self.drains(t)?;
        }
        // Apply faults active during [t, t+1s).
        for zone in &mut self.model.zones {
            zone.load_factor = 1.0;
            for c in &mut zone.comps {
                c.down = false;
                c.cap_factor = 1.0;
                c.latency_factor = 1.0;
            }
        }
        // A load surge is benign: its effects on the signals are real.
        let surges: Vec<(i64, i64, usize, f64)> = self
            .faults
            .iter()
            .filter(|f| f.kind == "load_surge" && f.start == t)
            .map(|f| (f.start, f.end, f.zone, f.factor))
            .collect();
        for (start, end, z, factor) in surges {
            self.write_event(
                "load_surge",
                Vec::new(),
                start,
                end + SURGE_SETTLE_NS,
                json!({"origin_zone": ZONES[z], "factor": factor}),
            )?;
        }
        for f in &self.faults {
            if t < f.start || t >= f.end {
                continue;
            }
            let zone = &mut self.model.zones[f.zone];
            match f.kind.as_str() {
                // A surge ramps up and down over SURGE_RAMP_NS, as traffic
                // does, rather than stepping.
                "load_surge" => {
                    let up = (t - f.start) as f64 / SURGE_RAMP_NS as f64;
                    let down = (f.end - t) as f64 / SURGE_RAMP_NS as f64;
                    zone.load_factor *= 1.0 + (f.factor - 1.0) * up.min(down).min(1.0);
                }
                kind => {
                    let comps: Vec<usize> = f.comp.map_or_else(|| vec![0, 1, 2], |c| vec![c]);
                    for c in comps {
                        let comp = &mut zone.comps[c];
                        match kind {
                            "zone_failure" => comp.down = true,
                            "capacity_loss" => comp.cap_factor *= f.factor,
                            _ => comp.latency_factor *= f.factor,
                        }
                    }
                }
            }
        }
        if self.cluster.is_some() {
            let mut desired = [[0u32; 3]; 3];
            for (z, row) in desired.iter_mut().enumerate() {
                for (c, d) in row.iter_mut().enumerate() {
                    *d = self.model.zones[z].comps[c].instances;
                }
            }
            let cl = self.cl();
            cl.desired = desired;
            if cl.schedule(t) {
                self.cluster_changed(t)?;
            } else {
                self.sync_running(t);
            }
        }
        let before: Vec<u64> = if self.sc.messy.pods {
            self.model
                .zones
                .iter()
                .flat_map(|z| z.comps.iter().map(|c| c.errors_total))
                .collect()
        } else {
            Vec::new()
        };
        self.model.step(t);
        if self.sc.messy.pods {
            for z in 0..3 {
                for c in 0..3 {
                    let after = self.model.zones[z].comps[c].errors_total;
                    let delta = after.saturating_sub(before[z * 3 + c]);
                    let alive: Vec<usize> = (0..self.pods.len())
                        .filter(|&i| {
                            self.pods[i].alive && self.pods[i].z == z && self.pods[i].c == c
                        })
                        .collect();
                    if delta == 0 || alive.is_empty() {
                        continue;
                    }
                    let per = delta as f64 / alive.len() as f64;
                    for i in alive {
                        self.pods[i].errors += self.messy_rng.round_count(per);
                    }
                }
            }
        }
        for z in 0..3 {
            self.model.zones[z].agent_queue =
                (self.agent_sent[z] as f64 * AGENT_FLUSH_NS as f64 / SEC as f64).round();
            self.agent_sent[z] = 0;
        }

        // Log lines for [t, t+1s): heartbeat first, then individual lines.
        for s in 0..self.series.len() {
            let Source::Log(z, c, tmpl) = self.series[s].source else {
                continue;
            };
            if t < self.rt[s].suppress_until {
                self.rt[s].lines_since_hb = 0;
                if t >= self.rt[s].next_hb {
                    self.rt[s].next_hb += self.series[s].interval_ns;
                }
                continue;
            }
            if t >= self.rt[s].next_hb {
                if self.rt[s].lines_since_hb == 0 {
                    self.emit(s, t, 0.0)?;
                }
                self.rt[s].lines_since_hb = 0;
                self.rt[s].next_hb += self.series[s].interval_ns;
            }
            let n = self.model.zones[z].comps[c].lines[tmpl];
            if n == 0 {
                continue;
            }
            let (tid, _, sev, body) = LOG_TEMPLATES[tmpl];
            self.truth.write(&TruthRecord::Log {
                at_ns: t,
                zone: ZONES[z].into(),
                component: COMPONENTS[c].into(),
                series: self.series[s].id,
                template_id: tid,
                severity: sev.into(),
                body: body.into(),
                count: n,
            })?;
            let gap = SEC / n as i64;
            for i in 0..n as i64 {
                let et = t + gap * i + gap / 2;
                self.emit(s, et, 1.0)?;
                self.rt[s].lines_since_hb += 1;
            }
        }
        Ok(())
    }

    /// Current model value for a metric series.
    fn read_value(&mut self, s: usize, t: i64) -> f64 {
        if !self.frozen.is_empty()
            && self
                .frozen
                .iter()
                .any(|&(fs, a, b)| fs == s && t >= a && t < b)
        {
            if let Some(&v) = self.frozen_vals.get(&s) {
                return v;
            }
            let v = self.live_value(s, t);
            self.frozen_vals.insert(s, v);
            return v;
        }
        self.frozen_vals.remove(&s);
        self.live_value(s, t)
    }

    fn live_value(&mut self, s: usize, t: i64) -> f64 {
        let m = &self.model;
        match self.series[s].source {
            Source::Requests(z, c) => m.zones[z].comps[c].requests_total as f64,
            Source::Errors(z, c) => m.zones[z].comps[c].errors_total as f64,
            Source::Latency(z, c) => m.zones[z].comps[c].latency_ms,
            Source::Throughput(z, c) => m.zones[z].comps[c].throughput,
            Source::Queue(z, c) => m.zones[z].comps[c].queue.round(),
            Source::Cpu(z, c) => m.zones[z].comps[c].cpu,
            Source::Instances(z, c) => f64::from(m.zones[z].comps[c].instances),
            Source::Log(..) => 0.0,
            Source::AgentExported(z) => m.zones[z].agent_exported as f64,
            Source::AgentQueue(z) => m.zones[z].agent_queue,
            Source::GatewayExported => m.gateway_exported as f64,
            Source::CustomerLoad(z) => detmath::round_to(m.zones[z].load_rps, 10.0),
            Source::PodCpu(i) => {
                let p = &self.pods[i];
                let base = m.zones[p.z].comps[p.c].cpu;
                let bias = p.cpu_bias;
                let noise = self.rt[s].rng.normal();
                detmath::round_to((base * bias + 2.0 * noise).clamp(0.0, 100.0), 10.0)
            }
            Source::PodErrors(i) => self.pods[i].errors as f64,
            Source::Pending(z) => f64::from(self.cluster.as_ref().map_or(0, |c| c.pending(z))),
            Source::NodesReady(z) => {
                f64::from(self.cluster.as_ref().map_or(0, |c| c.ready_nodes(z, t)))
            }
            Source::AllocatableCpu(z) => self
                .cluster
                .as_ref()
                .map_or(0.0, |c| detmath::round_to(c.allocatable_cpu(z, t), 100.0)),
            Source::RequestedCpu(z) => self
                .cluster
                .as_ref()
                .map_or(0.0, |c| detmath::round_to(c.requested_cpu(z), 100.0)),
            Source::NodeCpuUsage(z) => {
                let Some(c) = &self.cluster else { return 0.0 };
                let used: f64 = (0..3)
                    .map(|k| m.zones[z].comps[k].cpu / 100.0 * f64::from(c.bound[z][k]))
                    .sum();
                // Millicores, as the kubelet reports.
                detmath::round_to(used * c.spec.pod_cpu, 1000.0)
            }
            Source::K8sCpu(z, c) => m.zones[z].comps[c].cpu,
            Source::Canary(_) => {
                let k = self.rt[s].canary_k;
                self.rt[s].canary_k += 1;
                40.0 + (k % 10) as f64
            }
        }
    }

    fn active(&self, s: usize, t: i64) -> impl Iterator<Item = usize> + '_ {
        self.inj_by_series[s].iter().copied().filter(move |&i| {
            let inj = &self.injections[i];
            t >= inj.start && t < inj.end
        })
    }

    fn emit_scheduled(&mut self, s: usize, t: i64) -> io::Result<()> {
        if self.rt[s].ended {
            return Ok(());
        }
        if t >= self.rt[s].suppress_until && !self.is_silenced(s) {
            let v = self.read_value(s, t);
            self.emit(s, t, v)?;
        }
        // Next emission: burst, thinning or the nominal grid.
        let e = self.series[s].interval_ns;
        let mut next = None;
        for i in self.active(s, t).collect::<Vec<_>>() {
            match self.injections[i].kind {
                Kind::TooRapid { interval_ns } => next = Some(t + interval_ns),
                Kind::Infrequent { factor } if next.is_none() => {
                    next = Some(t + (e as f64 * factor).round() as i64)
                }
                _ => {}
            }
        }
        let phase = self.rt[s].phase;
        let mut grid = phase + ((t - phase).div_euclid(e) + 1) * e;
        if self.sc.messy.scrape_jitter_ms > 0.0 {
            // Scrapes happen a little after their nominal time; keep the
            // grid nominal so the jitter does not accumulate.
            let j = (self.sc.messy.scrape_jitter_ms * 1e6) as u64;
            grid += self.rt[s].rng.below(j + 1) as i64;
        }
        self.q.schedule(next.unwrap_or(grid), Ev::Emit(s as u32));
        Ok(())
    }

    /// Emit one sample from the source at send time `t`: apply injections,
    /// assign a sequence number, route it through the observability path.
    fn emit(&mut self, s: usize, t: i64, value: f64) -> io::Result<()> {
        let def = &self.series[s];
        let e = def.interval_ns;
        let (min, max, max_step, kind) = (def.min, def.max, def.max_step, def.kind);
        let mut v = value;
        let mut event = t;
        let mut extra_lag: i64 = 0;
        let mut bypass_fifo = false;
        let mut drop = false;
        let active: Vec<usize> = self.active(s, t).collect();
        for i in active {
            let inj = &mut self.injections[i];
            let n = {
                let c = inj.counters.entry(s).or_insert(0);
                *c += 1;
                *c
            };
            match inj.kind {
                Kind::Missing => drop = true,
                Kind::Zeroed => v = 0.0,
                Kind::Overflow(OvMode::CounterReset) => {
                    let off = *inj.offsets.entry(s).or_insert(v - 1.0);
                    v = (v - off).max(0.0);
                }
                Kind::Overflow(OvMode::ExceedMax) => {
                    v = if max.is_finite() { max * 2.0 } else { f64::MAX }
                }
                Kind::Overflow(OvMode::Infinity) => v = f64::INFINITY,
                Kind::Corrupt(CoMode::Nan) => v = f64::NAN,
                Kind::Corrupt(CoMode::BelowMin) => v = min - (v.abs() + 1.0),
                Kind::Corrupt(CoMode::Step) => {
                    let jump = 4.0 * max_step;
                    v = if v + jump <= max { v + jump } else { v - jump };
                }
                Kind::Corrupt(CoMode::FutureTs) => event = t + 2_500 * MS,
                Kind::OutOfOrderHold { every } => {
                    if n % u64::from(every) == 1 || every == 1 {
                        extra_lag += e + e / 2 + 300 * MS;
                        bypass_fifo = true;
                    }
                }
                Kind::OutOfOrderSkew { every, skew_ns } => {
                    if n % u64::from(every) == 1 || every == 1 {
                        event = t - skew_ns.unwrap_or(e + e / 2);
                    }
                }
                Kind::Delayed { delay_ns } => extra_lag += delay_ns,
                Kind::Coordination { scale } => v *= scale,
                Kind::CorruptBias { factor } => {
                    if kind == MetricKind::Counter {
                        let off = *inj.offsets.entry(s).or_insert(v);
                        v = (off + (v - off) * factor).round();
                    } else {
                        v = detmath::round_to(v * factor, 100.0);
                    }
                }
                Kind::Degradation {
                    lag_ns,
                    value_drift,
                    drop_rate,
                } => {
                    let frac =
                        ((t - inj.start) as f64 / (inj.end - inj.start) as f64).clamp(0.0, 1.0);
                    extra_lag += (lag_ns * frac).round() as i64;
                    v *= 1.0 + value_drift * frac;
                    if kind == MetricKind::Counter || kind == MetricKind::Gauge {
                        v = detmath::round_to(v, 100.0);
                    }
                    if inj.rng.chance(drop_rate * frac) {
                        drop = true;
                    }
                }
                Kind::TooRapid { .. } | Kind::Infrequent { .. } | Kind::Recorded => {}
            }
        }
        let rt = &mut self.rt[s];
        // The source numbers every sample it sends, so drops leave sequence gaps.
        rt.seq += 1;
        if drop {
            return Ok(());
        }
        let seq = if matches!(self.series[s].source, Source::CustomerLoad(_)) {
            0
        } else {
            rt.seq
        };
        // Observability path: agent batch flush, then the gateway.
        let zone = self.series[s].zone_idx;
        let (period, phase) = match zone {
            Some(z) => (AGENT_FLUSH_NS, 37 * MS * z as i64 + 11 * MS),
            None => (GATEWAY_FLUSH_NS, 5 * MS),
        };
        let flush = phase + (t - phase).div_euclid(period) * period + period;
        let gw = rt.rng.range_i64(15 * MS, 60 * MS) + rt.rng.range_i64(0, 5 * MS);
        let mut arrival = flush + gw + extra_lag;
        if let Some(z) = zone {
            // A network blip holds the agent's batch until the link recovers.
            if let Some(&(_, b_end)) = self.blips[z].iter().find(|&&(a, b)| t >= a && t < b) {
                arrival = arrival.max(b_end + gw);
            }
            // A skewed agent clock stamps event times off by a few hundred ms.
            for &(sz, a, b, off) in &self.skews {
                if sz == z && t >= a && t < b {
                    event += off;
                }
            }
        }
        if !bypass_fifo {
            arrival = arrival.max(rt.last_arrival);
            rt.last_arrival = arrival;
        }
        if let Some(z) = zone {
            self.agent_sent[z] += 1;
            self.model.zones[z].agent_exported += 1;
        }
        self.model.gateway_exported += 1;
        self.q.schedule(
            arrival,
            Ev::Deliver(Pending {
                s: s as u32,
                event_ns: event,
                arrival_ns: arrival,
                seq,
                value: v,
                start_ns: if self.series[s].kind == MetricKind::Counter {
                    self.rt[s].start_ns
                } else {
                    0
                },
            }),
        );
        Ok(())
    }

    fn deliver(&mut self, p: Pending) -> io::Result<()> {
        let s = p.s as usize;
        if let (Source::K8sCpu(z, c), Some(cl)) = (self.series[s].source, &mut self.cluster)
            && p.value.is_finite()
        {
            cl.hpa_view[z][c] = Some((p.value, p.arrival_ns));
        }
        self.input.write(&InputRecord::Sample(InputSample {
            series: self.series[s].id,
            event_ns: p.event_ns,
            arrival_ns: p.arrival_ns,
            seq: p.seq,
            value: p.value,
            start_ns: p.start_ns,
            class: self.series[s].class,
        }))?;
        self.stats.samples += 1;
        if let Some(o) = &mut self.otlp {
            o.push(
                &self.series,
                Point {
                    series: s,
                    event_ns: p.event_ns,
                    arrival_ns: p.arrival_ns,
                    seq: p.seq,
                    value: p.value,
                    start_ns: if p.start_ns != 0 {
                        p.start_ns
                    } else {
                        self.rt[s].start_ns
                    },
                    retire: false,
                },
            )?;
        }
        // Derived too-rapid truth: arrival windows over the series budget.
        let w = p.arrival_ns.div_euclid(SEC);
        let budget = self.series[s].budget;
        let rt = &mut self.rt[s];
        if w != rt.win {
            rt.win = w;
            rt.win_count = 0;
        }
        rt.win_count += 1;
        self.stats.max_window_count = self.stats.max_window_count.max(rt.win_count);
        if rt.win_count == budget + 1 {
            let scripted = self.inj_by_series[s].iter().any(|&i| {
                let inj = &self.injections[i];
                inj.hazard == "too_rapid"
                    && p.arrival_ns >= inj.start
                    && p.arrival_ns < inj.truth_end + 2 * SEC
            });
            if !scripted {
                let (ws, we) = (w * SEC, (w + 1) * SEC);
                match rt.flag_open {
                    Some((a, b)) if ws - b <= 5 * SEC => rt.flag_open = Some((a, we)),
                    Some(prev) => {
                        self.derived.push((s, prev.0, prev.1));
                        rt.flag_open = Some((ws, we));
                    }
                    None => rt.flag_open = Some((ws, we)),
                }
            }
        }
        Ok(())
    }

    fn autoscaler(&mut self, t: i64) -> io::Result<()> {
        for (z, zname) in ZONES.iter().enumerate() {
            for (c, cname) in COMPONENTS.iter().enumerate() {
                // A planned drain pauses scale-in of what it drains (as
                // drain runbooks pin replicas), so the restore finds the
                // capacity it left.
                let held = self.model.zones[z].planned_drain;
                // `hpa_reads = "telemetry"`: what metrics-server delivered,
                // blind when it is too old (FailedGetResourceMetric).
                let view = match &self.cluster {
                    // The HPA's initial readiness delay (30 s by default).
                    Some(cl) if cl.spec.hpa_reads == "telemetry" && t < HPA_INITIAL_DELAY_NS => {
                        Some(None)
                    }
                    Some(cl) if cl.spec.hpa_reads == "telemetry" => Some(
                        cl.hpa_view[z][c]
                            .filter(|&(_, at)| t - at <= HPA_VIEW_MAX_AGE_NS)
                            .map(|(v, _)| v / 100.0),
                    ),
                    _ => None,
                };
                let comp = &mut self.model.zones[z].comps[c];
                if comp.down || t < comp.cooldown_until_ns {
                    continue;
                }
                let held = held || comp.drained;
                let u = match view {
                    None => comp.util,
                    Some(Some(u)) => u,
                    Some(None) => continue,
                };
                let inst = comp.instances;
                let (action, delta) = if u > 0.65 {
                    (
                        "scale_out",
                        ((f64::from(inst) * (u / 0.5 - 1.0)).ceil() as i32).clamp(1, 20),
                    )
                } else if u < 0.2 && inst > 2 && !held {
                    ("scale_in", -1)
                } else {
                    continue;
                };
                comp.instances = (i64::from(inst) + i64::from(delta)).clamp(1, 1000) as u32;
                comp.cooldown_until_ns = t + 60 * SEC;
                let params = json!({"by": delta.abs(), "from": inst, "utilization": detmath::round_to(u, 100.0)});
                if view.is_some() {
                    for w in &mut self.stale_windows {
                        if w.0 == z && w.1 == c && t >= w.3 + STALE_AFTER_NS && t < w.4 {
                            w.5 = true;
                        }
                    }
                }
                self.action("autoscaler", action, format!("{cname}.{zname}"), t, params)?;
                self.reconcile_pods(z, c, t)?;
            }
        }
        Ok(())
    }

    fn ai_sre(&mut self, t: i64) -> io::Result<()> {
        for (z, zname) in ZONES.iter().enumerate() {
            let r = self.model.take_error_ratio(z);
            let muted = self
                .ai_sre_mute
                .iter()
                .any(|&(mz, a, b)| mz == z && t >= a && t < b);
            let zone = &mut self.model.zones[z];
            if zone.shifted {
                continue;
            }
            if r > 0.25 {
                zone.strikes += 1;
            } else {
                zone.strikes = 0;
            }
            if zone.strikes >= self.sc.ai_sre_strikes && !muted {
                zone.shifted = true;
                zone.weight = 0.0;
                let params = json!({"weight": 0.0, "error_ratio": detmath::round_to(r, 1000.0)});
                self.action(
                    "ai_sre",
                    "shift_traffic",
                    format!("zone.{zname}"),
                    t,
                    params,
                )?;
            }
        }
        Ok(())
    }

    fn operator(&mut self, t: i64) -> io::Result<()> {
        for (z, zname) in ZONES.iter().enumerate() {
            if !self.model.zones[z].shifted || self.model.zones[z].planned_drain {
                continue;
            }
            let faulty = self
                .faults
                .iter()
                .any(|f| f.zone == z && f.kind == "zone_failure" && t < f.end + 120 * SEC);
            if !faulty {
                let zone = &mut self.model.zones[z];
                zone.shifted = false;
                zone.weight = 1.0;
                zone.strikes = 0;
                self.action(
                    "operator",
                    "restore_traffic",
                    format!("zone.{zname}"),
                    t,
                    json!({"weight": 1.0}),
                )?;
            }
        }
        Ok(())
    }
    fn write_event(
        &mut self,
        event: &str,
        series: Vec<usize>,
        start: i64,
        end: i64,
        params: Value,
    ) -> io::Result<()> {
        let id = self.next_event_id;
        self.next_event_id += 1;
        self.truth.write(&TruthRecord::Event {
            id,
            event: event.into(),
            series: series.iter().map(|&s| self.series[s].id).collect(),
            start_ns: start,
            end_ns: end,
            params,
        })
    }

    fn setup_messy(&mut self) -> io::Result<()> {
        let m = &self.sc.messy;
        let end = self.end_ns;
        for p in 0..self.pods.len() {
            let s = self.pods[p].series[1];
            let pod = self.series[s].attrs.get("pod").cloned().unwrap_or_default();
            self.write_event("sparse_counter", vec![s], 0, end, json!({"pod": pod}))?;
        }
        if m.scrape_jitter_ms > 0.0 {
            self.write_event(
                "scrape_jitter",
                Vec::new(),
                0,
                end,
                json!({"jitter_ms": m.scrape_jitter_ms}),
            )?;
        }
        if m.network_blips_per_hour > 0.0 {
            let mean_gap = 3600.0 / m.network_blips_per_hour;
            for z in 0..3 {
                let mut t = 0.0;
                loop {
                    t += mean_gap * (0.5 + self.messy_rng.uniform());
                    let start = secs(t);
                    if start >= end {
                        break;
                    }
                    let dur = secs(
                        (0.3 + self.messy_rng.uniform() * (m.blip_max_ms / 1000.0 - 0.3)).max(0.1),
                    );
                    self.blips[z].push((start, start + dur));
                }
            }
            for (z, zname) in ZONES.iter().enumerate() {
                for (a, b) in self.blips[z].clone() {
                    self.write_event(
                        "network_blip",
                        Vec::new(),
                        a,
                        b + SEC,
                        json!({"zone": zname, "stall_ms": (b - a) / MS}),
                    )?;
                }
            }
        }
        for sk in m.clock_skews.clone() {
            let z = zone_index(&sk.zone)
                .ok_or_else(|| io::Error::other(format!("bad zone {}", sk.zone)))?;
            let (a, b, off) = (
                secs(sk.start_s),
                secs(sk.end_s),
                (sk.offset_ms * 1e6).round() as i64,
            );
            self.skews.push((z, a, b, off));
            self.write_event(
                "clock_skew",
                Vec::new(),
                a,
                b + 2 * SEC,
                json!({"zone": sk.zone, "offset_ms": sk.offset_ms}),
            )?;
        }
        for (d, dep) in m.deploys.clone().iter().enumerate() {
            let c = comp_index(&dep.component)
                .ok_or_else(|| io::Error::other(format!("bad component {}", dep.component)))?;
            let start = secs(dep.start_s);
            let last = start + 2 * secs(dep.zone_interval_s) + secs(dep.restart_gap_s);
            let series: Vec<usize> = (0..self.series.len())
                .filter(|&s| {
                    self.series[s].component == COMPONENTS[c]
                        && !matches!(
                            self.series[s].source,
                            Source::PodCpu(_) | Source::PodErrors(_)
                        )
                })
                .collect();
            self.write_event(
                "rolling_deploy",
                series,
                start,
                last,
                json!({"component": dep.component, "version": dep.version}),
            )?;
            for z in 0..3 {
                self.q.schedule(
                    start + z as i64 * secs(dep.zone_interval_s),
                    Ev::Deploy(d as u32, z as u32),
                );
            }
        }
        for (i, sp) in m.scales.iter().enumerate() {
            self.q.schedule(secs(sp.at_s), Ev::MessyScale(i as u32));
        }
        Ok(())
    }

    /// Create a pod with its two series. `publish` writes the series to truth
    /// and leaves the config to be republished by the caller.
    fn add_pod(&mut self, z: usize, c: usize, t: i64, announce: bool) -> io::Result<usize> {
        let idx = self.pods.len();
        let name = format!(
            "{}-{}-{:05x}",
            COMPONENTS[c],
            ZONES[z],
            self.messy_rng.below(0x10_0000)
        );
        let defs = catalog::pod_series(z, c, &name, idx);
        let mut ids = [0usize; 2];
        for (k, def) in defs.into_iter().enumerate() {
            let s = self.series.len();
            // A new pod is scraped from a few seconds after it starts.
            let ready = if announce {
                t + 2 * SEC + self.messy_rng.below(4 * SEC as u64) as i64
            } else {
                0
            };
            self.rt.push(new_rt(
                self.seed,
                s,
                def.interval_ns,
                ready,
                if announce { t } else { -3_600 * SEC },
            ));
            self.inj_by_series.push(Vec::new());
            if announce {
                self.truth.write(&TruthRecord::Series {
                    series: def.id,
                    name: def.name.clone(),
                    zone: def.zone.clone(),
                    component: def.component.clone(),
                    signal: def.signal.to_string(),
                    metric_kind: def.kind.as_str().to_string(),
                    expected_interval_ns: def.interval_ns,
                    attrs: def.attrs.clone(),
                })?;
                self.q.schedule(self.rt[s].phase, Ev::Emit(s as u32));
            }
            self.series.push(def);
            ids[k] = s;
        }
        let cpu_bias = 0.9 + 0.2 * self.messy_rng.uniform();
        self.pods.push(Pod {
            z,
            c,
            series: ids,
            errors: 0,
            cpu_bias,
            alive: true,
        });
        if announce {
            self.write_event(
                "sparse_counter",
                vec![ids[1]],
                t,
                self.end_ns,
                json!({"pod": name}),
            )?;
        }
        Ok(idx)
    }

    /// The series stops at `t`. Host discovery notices a few seconds later
    /// (after anything still in flight has arrived) and retires it.
    fn end_series(&mut self, s: usize, t: i64, reason: &str) -> io::Result<()> {
        self.rt[s].ended = true;
        self.stats.series_ended += 1;
        let retire_at = (t + RETIRE_DELAY_NS).max(self.rt[s].last_arrival.saturating_add(MS));
        self.q.schedule(retire_at, Ev::Retire(s as u32));
        self.truth.write(&TruthRecord::SeriesEnd {
            series: self.series[s].id,
            at_ns: t,
            reason: reason.into(),
        })
    }

    /// Match the pods of (z, c) to its instance count: scale-out adds pods
    /// (new series, configured by class, so no table republication),
    /// scale-in removes the newest (their series end and are retired).
    fn reconcile_pods(&mut self, z: usize, c: usize, t: i64) -> io::Result<()> {
        if !self.sc.messy.pods {
            return Ok(());
        }
        let want = self.model.zones[z].comps[c].instances as usize;
        let alive: Vec<usize> = (0..self.pods.len())
            .filter(|&i| self.pods[i].alive && self.pods[i].z == z && self.pods[i].c == c)
            .collect();
        if alive.len() < want {
            let mut new = Vec::new();
            for _ in alive.len()..want {
                let p = self.add_pod(z, c, t, true)?;
                new.extend(self.pods[p].series);
            }
            self.write_event(
                "scale_out",
                new,
                t,
                t + 20 * SEC,
                json!({"target": format!("{}.{}", COMPONENTS[c], ZONES[z])}),
            )?;
        } else if alive.len() > want {
            let mut gone = Vec::new();
            for &p in alive.iter().rev().take(alive.len() - want) {
                self.pods[p].alive = false;
                for s in self.pods[p].series {
                    self.end_series(s, t, "scale_in")?;
                    gone.push(s);
                }
            }
            self.write_event(
                "scale_in",
                gone,
                t,
                t + 10 * SEC,
                json!({"target": format!("{}.{}", COMPONENTS[c], ZONES[z])}),
            )?;
        }
        Ok(())
    }

    /// One zone of a rolling deploy: the zone's service process restarts
    /// (counters reset to zero, a short gap) and its pods are replaced.
    fn deploy_zone(&mut self, d: usize, z: usize, t: i64) -> io::Result<()> {
        let dep = self.sc.messy.deploys[d].clone();
        let c = comp_index(&dep.component).unwrap_or(0);
        let gap = secs(3.0 + self.messy_rng.uniform() * (dep.restart_gap_s - 3.0).max(0.0));
        let restart_at = t + gap;
        let comp = &mut self.model.zones[z].comps[c];
        comp.requests_total = 0;
        comp.errors_total = 0;
        let series: Vec<usize> = (0..self.series.len())
            .filter(|&s| {
                let def = &self.series[s];
                def.zone_idx == Some(z)
                    && def.component == COMPONENTS[c]
                    && !matches!(def.source, Source::PodCpu(_) | Source::PodErrors(_))
            })
            .collect();
        for &s in &series {
            self.rt[s].suppress_until = restart_at;
            if self.series[s].kind == MetricKind::Counter {
                // The new process declares a new epoch and numbers its
                // samples from 1 again (hot-path.md 6.1a).
                self.rt[s].start_ns = restart_at;
                self.rt[s].seq = 0;
            }
        }
        let target = format!("{}.{}", dep.component, ZONES[z]);
        self.action(
            "deployer",
            "deploy",
            target.clone(),
            t,
            json!({"version": dep.version, "rolling": true}),
        )?;
        self.write_event(
            "process_restart",
            series,
            t,
            restart_at,
            json!({"target": target, "version": dep.version, "start_time_ns": restart_at, "gap_ms": gap / MS}),
        )?;
        if self.sc.messy.pods {
            let old: Vec<usize> = (0..self.pods.len())
                .filter(|&i| self.pods[i].alive && self.pods[i].z == z && self.pods[i].c == c)
                .collect();
            let mut touched = Vec::new();
            for &p in &old {
                let np = self.add_pod(z, c, t, true)?;
                touched.extend(self.pods[np].series);
                self.pods[p].alive = false;
                for s in self.pods[p].series {
                    self.end_series(s, t, "pod_replaced")?;
                    touched.push(s);
                }
            }
            self.write_event(
                "pod_replace",
                touched,
                t,
                t + gap + 10 * SEC,
                json!({"target": target, "version": dep.version}),
            )?;
        }
        Ok(())
    }
}
