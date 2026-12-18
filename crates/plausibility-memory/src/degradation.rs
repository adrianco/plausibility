//! Hazard 10, degradation over time (ADR 14), in the order of reliance:
//! canaries, baselines and drift, state memory, operator feedback.
//! docs/spec/cold-path.md, "Hazard 10".

use crate::canary::{Canary, CanaryContract, CanaryEvent};
use crate::cold::ColdPath;
use crate::drift::{BaselineRecord, DriftParams, MetricSpec, Outcome, Tracker};
use crate::feedback::OperatorFeedback;
use crate::gate::{EvidenceRule, ProofGate};
use crate::state::{self, HnswStateMemory, SeriesWindow};
use crate::traits::{Feedback, Gate, Judgement, SeriesInfo, Sid, StateMemory, Topology};
use plausibility_corpus::output::flags;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};

const SEC: i64 = 1_000_000_000;

/// Hot-path hazard bits counted in the hazard-rate baseline: missing,
/// overflow, out of order, too rapid, infrequent, delayed. (Corrupt shares
/// its bit with the cold path's redundant-measure check, so it is left out.)
const HOT_RATE_MASK: u16 = flags::MISSING
    | flags::OVERFLOW
    | flags::OUT_OF_ORDER
    | flags::TOO_RAPID
    | flags::INFREQUENT
    | flags::DELAYED;

/// Bits the cold path itself sets (and `UNCHECKED`, `SUMMARISED`): not
/// evidence of the hot path's view.
const COLD_BITS: u16 = flags::ZEROED
    | flags::CORRUPT
    | flags::COORDINATION
    | flags::DEGRADATION
    | flags::UNCHECKED
    | flags::SUMMARISED;

const LAG: usize = 0;
const INTERVAL: usize = 1;
const VALUE: usize = 2;
const RATE: usize = 3;

const SPECS: [MetricSpec; 4] = [
    // Lag in milliseconds. Normal per-series spread is a few tens of ms.
    MetricSpec {
        name: "lag",
        min_sigma: 20.0,
        rel_sigma: 0.0,
        up_only: true,
    },
    // Mean event-time spacing over a window, in expected intervals; lost
    // samples stretch it.
    MetricSpec {
        name: "interval",
        min_sigma: 0.02,
        rel_sigma: 0.0,
        up_only: true,
    },
    // log10 of the value relative to the median of its peers (other zones
    // or pods), so shared load changes cancel.
    MetricSpec {
        name: "value",
        min_sigma: 0.02,
        rel_sigma: 0.0,
        up_only: false,
    },
    // Fraction of a window's records with a hot-path hazard flag.
    MetricSpec {
        name: "hazard_rate",
        min_sigma: 0.05,
        rel_sigma: 0.0,
        up_only: true,
    },
];

/// Tunables for hazard 10. Defaults are the values in docs/spec/cold-path.md.
#[derive(Clone, Debug)]
pub struct H10Config {
    pub check_canary: bool,
    pub check_drift: bool,
    /// State memory: off by default (it adds no detection, see cold-path.md).
    pub check_state: bool,
    pub contract: CanaryContract,
    /// Canary outcomes kept per canary.
    pub canary_window: usize,
    /// Failures among them that flag the whole path.
    pub canary_path_failures: usize,
    /// CUSUM allowance and decision interval (sigmas).
    pub k: f64,
    pub h: f64,
    /// Winsorisation of observations (sigmas).
    pub clip: f64,
    /// Observations behind a per-sample baseline (lag, value).
    pub min_n_sample: u32,
    /// Windows behind a windowed baseline (interval, hazard rate).
    pub min_n_window: u32,
    /// Samples per window for the windowed metrics.
    pub window: u32,
    /// A shift that alarms within this many observations of its onset is
    /// a step (relearned), not a drift.
    pub step_len: u64,
    /// A flag is held this many expected intervals after its last evidence.
    pub hold_intervals: i64,
    /// Ignore a series this long after an announced deploy ends.
    pub deploy_settle_ns: i64,
    /// A lag drift alarm is a step when at least this many other series on
    /// its path stepped the same way within `path_step_window_ns` (or
    /// `step_len + 4` of its own intervals, if longer): a clock step or a
    /// path change moves every series' lag at once.
    pub path_step_min: usize,
    pub path_step_window_ns: i64,
    /// Floor on the lag baseline's sigma for log series, in ms: one agent
    /// flush period (the simulator's agent flushes every 200 ms). A log
    /// line's lag includes where it fell in the flush window and how many
    /// lines queued with it, so a burst of lines moves lag by up to about a
    /// flush period with nothing wrong on the path (zone-failure: 45 to
    /// 164 ms during a timeout flood); a degraded path moves it by seconds.
    /// At 100 ms such a burst still accumulated as drift.
    pub log_lag_min_sigma_ms: f64,
    /// State memory window and learning period.
    pub state_window_ns: i64,
    pub state_learn_ns: i64,
    pub state_half_life_ns: i64,
}

impl Default for H10Config {
    fn default() -> Self {
        H10Config {
            check_canary: true,
            check_drift: true,
            check_state: false,
            contract: CanaryContract::default(),
            canary_window: 6,
            canary_path_failures: 3,
            k: 1.0,
            h: 10.0,
            clip: 3.0,
            min_n_sample: 30,
            min_n_window: 12,
            window: 6,
            step_len: 6,
            hold_intervals: 8,
            deploy_settle_ns: 30 * SEC,
            path_step_min: 3,
            path_step_window_ns: 60 * SEC,
            log_lag_min_sigma_ms: 200.0,
            state_window_ns: 60 * SEC,
            state_learn_ns: 900 * SEC,
            state_half_life_ns: 3600 * SEC,
        }
    }
}

/// Per-series hazard 10 state (held in the cold path's series table).
pub(crate) struct H10Series {
    pub(crate) trk: [Tracker; 4],
    iv_first: i64,
    iv_last: i64,
    iv_n: u32,
    hz_n: u32,
    hz_flagged: u32,
    /// Largest |z| per metric (lag, interval, value) in the state window.
    win_z: [Option<f64>; 3],
    win_flags: u16,
    pub(crate) drift_until: i64,
    state_until: i64,
    pub(crate) value_alarm_ns: i64,
    after_deploy: bool,
    /// The metrics that alarmed most recently (for reports).
    pub(crate) last_metric: Option<&'static str>,
}

impl Default for H10Series {
    fn default() -> Self {
        H10Series {
            trk: SPECS.map(Tracker::new),
            iv_first: i64::MIN,
            iv_last: i64::MIN,
            iv_n: 0,
            hz_n: 0,
            hz_flagged: 0,
            win_z: [None; 3],
            win_flags: 0,
            drift_until: i64::MIN,
            state_until: i64::MIN,
            value_alarm_ns: i64::MIN,
            after_deploy: false,
            last_metric: None,
        }
    }
}

/// A drift alarm, as written to `drift.jsonl`.
#[derive(Clone, Debug, Serialize)]
pub struct DriftEvent {
    pub series: u64,
    pub metric: &'static str,
    /// `drift`, or `step` (relearned, not flagged).
    pub kind: &'static str,
    pub at_ns: i64,
    pub direction: i8,
    pub z: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct H10Stats {
    pub canaries: u64,
    pub canary_checks: u64,
    pub canary_failures: BTreeMap<String, u64>,
    pub path_flags: u64,
    pub baselines_admitted: u64,
    pub baselines_rejected: u64,
    pub drift_alarms: BTreeMap<String, u64>,
    pub steps: BTreeMap<String, u64>,
    pub relearned_after_deploy: u64,
    pub relearned_after_control: u64,
    pub state_windows: u64,
    pub state_incidents: u64,
    pub states_stored: u64,
    pub feedback: u64,
}

pub struct Hazard10 {
    pub cfg: H10Config,
    pub(crate) canaries: HashMap<Sid, Canary>,
    gate: ProofGate,
    pub(crate) path_until: HashMap<String, i64>,
    /// Recent lag steps per path: (time, direction, series).
    path_lag_steps: HashMap<String, VecDeque<(i64, i8, Sid)>>,
    state: HnswStateMemory,
    state_next_ns: Option<i64>,
    state_start_ns: Option<i64>,
    state_run: HashMap<String, u32>,
    state_until: HashMap<String, i64>,
    pub feedback: OperatorFeedback,
    pub canary_events: Vec<CanaryEvent>,
    /// Every drift alarm, in order.
    pub drift_events: Vec<DriftEvent>,
    pub baselines: Vec<BaselineRecord>,
    pub stats: H10Stats,
}

impl Hazard10 {
    pub fn new(cfg: &crate::cold::ColdConfig) -> Self {
        let c = cfg.h10.clone();
        let mut state = HnswStateMemory::new(c.state_half_life_ns);
        if c.check_state {
            for (name, x) in state::incident_prototypes() {
                state.remember(&x, name, 0);
            }
        }
        Hazard10 {
            gate: ProofGate::new(EvidenceRule {
                min_n: c.min_n_window.min(c.min_n_sample),
                ..EvidenceRule::default()
            }),
            cfg: c,
            canaries: HashMap::new(),
            path_until: HashMap::new(),
            path_lag_steps: HashMap::new(),
            state,
            state_next_ns: None,
            state_start_ns: None,
            state_run: HashMap::new(),
            state_until: HashMap::new(),
            feedback: OperatorFeedback::default(),
            canary_events: Vec::new(),
            drift_events: Vec::new(),
            baselines: Vec::new(),
            stats: H10Stats::default(),
        }
    }

    /// Parameters for `metric` of a series with expected interval `e`.
    fn params(&self, metric: usize, e: i64) -> DriftParams {
        let windowed = metric == INTERVAL || metric == RATE;
        let per_obs = if windowed {
            e * i64::from(self.cfg.window)
        } else {
            e
        };
        DriftParams {
            k: self.cfg.k,
            h: self.cfg.h,
            clip: self.cfg.clip,
            min_n: if windowed {
                self.cfg.min_n_window
            } else {
                self.cfg.min_n_sample
            },
            step_len: self.cfg.step_len,
            episode_ns: self.cfg.hold_intervals * per_obs,
        }
    }

    /// The witness log's root after every admitted baseline.
    pub fn witness_root(&self) -> String {
        self.gate
            .root()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// The path a series travels: its zone's agent, then the gateway.
pub fn path_of(info: &SeriesInfo) -> String {
    if info.zone.is_empty() || info.zone == "global" {
        "otelgw".into()
    } else {
        format!("agent.{}", info.zone)
    }
}

impl ColdPath {
    pub(crate) fn h10_series(&mut self, info: &SeriesInfo) {
        if info.signal == "canary" && !self.h10.canaries.contains_key(&info.id) {
            self.h10.stats.canaries += 1;
            self.h10.canaries.insert(
                info.id,
                Canary::new(info.id, path_of(info), info.interval_ns),
            );
        }
    }

    /// A control action moves load between instances and zones, so value
    /// baselines (relative to peers) of the components it touches are
    /// learned again; lag and interval baselines are unaffected.
    pub(crate) fn h10_control(&mut self, action: &str, target: &str) {
        if !matches!(
            action,
            "scale_out" | "scale_in" | "scale_to_zero" | "shift_traffic" | "restore_traffic"
        ) {
            return;
        }
        let (comp, zone) = target.split_once('.').unwrap_or((target, ""));
        let all = comp == "zone";
        // The components it calls, directly or not, in its zone: their load
        // moves with it (draining fraud.c moves payment.c's load to the
        // other zones' payment).
        let mut comps = vec![comp.to_string()];
        if !all && !zone.is_empty() {
            let mut local: Vec<String> = self
                .series
                .values()
                .filter(|s| s.info.zone == zone)
                .map(|s| s.info.component.clone())
                .collect();
            local.sort();
            local.dedup();
            loop {
                let before = comps.len();
                for c in &local {
                    if comps.contains(c) {
                        continue;
                    }
                    let callers = self.topo.callers(&format!("{c}.{zone}"));
                    if callers
                        .iter()
                        .any(|i| comps.iter().any(|d| *i == format!("{d}.{zone}")))
                    {
                        comps.push(c.clone());
                    }
                }
                if comps.len() == before {
                    break;
                }
            }
        }
        let mut n = 0;
        for s in self.series.values_mut() {
            if all || comps.contains(&s.info.component) {
                s.h10.trk[VALUE].relearn();
                s.h10.value_alarm_ns = i64::MIN;
                n += 1;
            }
        }
        self.h10.stats.relearned_after_control += n;
    }

    fn h10_h(&self, id: Sid) -> f64 {
        self.h10.cfg.h * 2f64.powf(f64::from(self.h10.feedback.penalty(id)))
    }

    /// Run and summary records: only their flags count (hazard rate).
    pub(crate) fn h10_flags(&mut self, id: Sid, f: u16) {
        if let Some(s) = self.series.get_mut(&id) {
            s.h10.win_flags |= f & !COLD_BITS;
        }
    }

    pub(crate) fn h10_sample(
        &mut self,
        id: Sid,
        event_ns: i64,
        arrival_ns: i64,
        seq: u64,
        value: f64,
        f: u16,
    ) {
        if self.h10.cfg.check_canary
            && let Some(c) = self.h10.canaries.get_mut(&id)
        {
            self.h10.stats.canary_checks += 1;
            let n0 = self.h10.canary_events.len();
            c.check(
                &self.h10.cfg.contract,
                event_ns,
                arrival_ns,
                seq,
                value,
                self.h10.cfg.canary_window,
                &mut self.h10.canary_events,
            );
            for e in &self.h10.canary_events[n0..] {
                let k = serde_json::to_value(e.failure)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                *self.h10.stats.canary_failures.entry(k).or_default() += 1;
            }
        }
        let drift_on = self.h10.cfg.check_drift;
        if !drift_on && !self.h10.cfg.check_state {
            return;
        }
        // Value relative to peers, computed before borrowing the series.
        let rel = self.h10_peer_relative(id, value, arrival_ns);
        let h = self.h10_h(id);
        let e = self
            .series
            .get(&id)
            .map_or(1, |s| s.info.interval_ns.max(1));
        let params: [DriftParams; 4] = [0, 1, 2, 3].map(|m| self.h10.params(m, e));
        let settle = self.h10.cfg.deploy_settle_ns;
        let log_lag_sigma = self.h10.cfg.log_lag_min_sigma_ms;
        let window = self.h10.cfg.window;
        let hold_k = self.h10.cfg.hold_intervals;
        let Some(s) = self.series.get_mut(&id) else {
            return;
        };
        let is_log = s.info.signal == "log";
        let path = path_of(&s.info);
        let hot = f & !COLD_BITS;
        s.h10.win_flags |= hot;
        let in_deploy = arrival_ns < s.deploy_until.saturating_add(settle);
        let h10 = &mut s.h10;
        if in_deploy {
            // Restarts move lag and spacing for reasons the deploy explains:
            // a restarted process scrapes at a new phase against the agent's
            // flush, so every baseline is learned again afterwards.
            h10.iv_n = 0;
            h10.hz_n = 0;
            h10.hz_flagged = 0;
            h10.after_deploy = true;
            return;
        }
        if h10.after_deploy {
            h10.after_deploy = false;
            for t in h10.trk.iter_mut() {
                t.relearn();
            }
            self.h10.stats.relearned_after_deploy += 1;
        }
        let mut alarms: Vec<(usize, Outcome)> = Vec::new();
        let gate: &mut dyn Gate = &mut self.h10.gate;
        let pubd = &mut self.h10.baselines;
        // A baseline learns only from samples the hot path did not flag.
        let learnable = hot == 0;
        // Lag. Log series have a wider noise floor (`log_lag_min_sigma_ms`).
        if is_log {
            let m = &mut h10.trk[LAG].spec.min_sigma;
            *m = m.max(log_lag_sigma);
        }
        let lag_ms = (arrival_ns - event_ns) as f64 / 1e6;
        if learnable || h10.trk[LAG].det.is_some() {
            if let Some(a) =
                h10.trk[LAG].observe(id, lag_ms, arrival_ns, params[LAG], h, gate, pubd)
            {
                alarms.push((LAG, a));
            }
            if h10.trk[LAG].det.is_some() {
                let z = h10.trk[LAG].last_z;
                h10.win_z[0] = Some(h10.win_z[0].map_or(z, |w: f64| w.max(z)));
            }
        }
        // Interval, over windows of `window` samples. Not for log series:
        // a log template's series reports when lines arrive, so its spacing
        // follows the rate of what it logs (errors, timeouts), not the
        // health of the path.
        if is_log {
            // No interval baseline.
        } else if h10.iv_n == 0 || event_ns < h10.iv_last {
            h10.iv_first = event_ns;
            h10.iv_last = event_ns;
            h10.iv_n = 1;
        } else {
            h10.iv_last = event_ns;
            h10.iv_n += 1;
            if h10.iv_n > window {
                let x = (h10.iv_last - h10.iv_first) as f64 / (h10.iv_n - 1) as f64 / e as f64;
                h10.iv_first = event_ns;
                h10.iv_n = 1;
                if let Some(a) =
                    h10.trk[INTERVAL].observe(id, x, arrival_ns, params[INTERVAL], h, gate, pubd)
                {
                    alarms.push((INTERVAL, a));
                }
                if h10.trk[INTERVAL].det.is_some() {
                    let z = h10.trk[INTERVAL].last_z;
                    h10.win_z[1] = Some(h10.win_z[1].map_or(z, |w: f64| w.max(z)));
                }
            }
        }
        // Value relative to peers.
        if let Some(x) = rel
            && (learnable || h10.trk[VALUE].det.is_some())
        {
            // The value is relative to the series' peers, so agreement is 0.
            // A drift back towards agreement (the alarm points at 0 from the
            // baseline's side and the reading is nearer 0 than the baseline)
            // is a recovery: the baseline was learned while the series
            // disagreed. It is relearned like a step, never flagged.
            let towards = h10.trk[VALUE]
                .det
                .as_ref()
                .map(|d| d.target().0)
                .filter(|m| x.abs() < m.abs());
            if let Some(a) = h10.trk[VALUE].observe(id, x, arrival_ns, params[VALUE], h, gate, pubd)
            {
                let a = match (a, towards) {
                    (Outcome::Drift(d), Some(m)) if f64::from(d) * m < 0.0 => {
                        h10.trk[VALUE].relearn();
                        Outcome::Step(d)
                    }
                    _ => a,
                };
                alarms.push((VALUE, a));
            }
            if h10.trk[VALUE].det.is_some() {
                let z = h10.trk[VALUE].last_z.abs();
                h10.win_z[2] = Some(h10.win_z[2].map_or(z, |w: f64| w.max(z)));
            }
        }
        // Hazard rate, over windows of `window` samples.
        h10.hz_n += 1;
        if hot & HOT_RATE_MASK != 0 {
            h10.hz_flagged += 1;
        }
        if h10.hz_n >= window {
            let x = f64::from(h10.hz_flagged) / f64::from(h10.hz_n);
            h10.hz_n = 0;
            h10.hz_flagged = 0;
            if let Some(a) = h10.trk[RATE].observe(id, x, arrival_ns, params[RATE], h, gate, pubd) {
                alarms.push((RATE, a));
            }
        }
        // Lag steps shared by the path turn its other series' lag drift
        // alarms into steps.
        let lag_window = self
            .h10
            .cfg
            .path_step_window_ns
            .max((self.h10.cfg.step_len as i64 + 4) * e);
        let steps = self.h10.path_lag_steps.entry(path).or_default();
        while steps
            .front()
            .is_some_and(|&(t, _, _)| t < arrival_ns - lag_window.max(600 * SEC))
        {
            steps.pop_front();
        }
        for (m, o) in alarms.iter_mut() {
            if *m != LAG {
                continue;
            }
            match *o {
                Outcome::Step(d) => steps.push_back((arrival_ns, d, id)),
                Outcome::Drift(d) => {
                    let shared = steps
                        .iter()
                        .filter(|&&(t, sd, sid)| {
                            sid != id && sd == d && t >= arrival_ns - lag_window
                        })
                        .count();
                    if shared >= self.h10.cfg.path_step_min {
                        h10.trk[LAG].relearn();
                        *o = Outcome::Step(d);
                    }
                }
            }
        }
        for &(m, o) in &alarms {
            let (kind, d) = match o {
                Outcome::Drift(d) => ("drift", d),
                Outcome::Step(d) => ("step", d),
            };
            self.h10.drift_events.push(DriftEvent {
                series: id,
                metric: SPECS[m].name,
                kind,
                at_ns: arrival_ns,
                direction: d,
                z: h10.trk[m].last_z,
            });
        }
        for (m, o) in alarms {
            if matches!(o, Outcome::Step(_)) {
                *self
                    .h10
                    .stats
                    .steps
                    .entry(SPECS[m].name.into())
                    .or_default() += 1;
                continue;
            }
            *self
                .h10
                .stats
                .drift_alarms
                .entry(SPECS[m].name.into())
                .or_default() += 1;
            h10.last_metric = Some(SPECS[m].name);
            if !drift_on {
                continue;
            }
            if m == VALUE {
                h10.value_alarm_ns = arrival_ns;
            } else {
                h10.drift_until = h10.drift_until.max(arrival_ns + hold_k * e);
            }
        }
    }

    /// `log10(v)` minus the median of `log10` of its own and its active
    /// peers' latest values, for positive gauges with at least two such peers.
    /// Peers are judged active at `t`, this sample's arrival time.
    fn h10_peer_relative(&mut self, id: Sid, v: f64, t: i64) -> Option<f64> {
        let s = self.series.get(&id)?;
        if !s.info.is_gauge() || !(v > 0.0 && v.is_finite()) || s.info.signal != "metric" {
            return None;
        }
        // Small whole-number gauges (queue depths, instance counts) move in
        // steps of 1, too coarse for a relative drift of a few percent.
        if v < 50.0 && v.fract() == 0.0 {
            return None;
        }
        let mut xs: Vec<f64> = self
            .peer_list(id)
            .into_iter()
            .filter_map(|p| self.series.get(&p))
            .filter(|p| p.active(t) && p.last_v > 0.0 && p.last_v.is_finite())
            .map(|p| p.last_v.log10())
            .collect();
        if xs.len() < 2 {
            return None;
        }
        // The median includes the series itself, so one drifting peer does
        // not move the reference of the others.
        xs.push(v.log10());
        xs.sort_by(f64::total_cmp);
        let m = if xs.len() % 2 == 1 {
            xs[xs.len() / 2]
        } else {
            (xs[xs.len() / 2 - 1] + xs[xs.len() / 2]) / 2.0
        };
        Some(v.log10() - m)
    }

    /// Decide `DEGRADATION` for every series at a batch boundary.
    pub(crate) fn check_degradation(&mut self, now: i64, out: &mut HashMap<Sid, u16>) {
        let cfg = self.h10.cfg.clone();
        self.h10.stats.baselines_admitted = self.h10.gate.admitted();
        self.h10.stats.baselines_rejected = self.h10.gate.rejected();
        // 1. Canaries.
        if cfg.check_canary {
            let mut ev = Vec::new();
            for c in self.h10.canaries.values_mut() {
                c.tick(now, cfg.canary_window, &mut ev);
            }
            for e in &ev {
                *self
                    .h10
                    .stats
                    .canary_failures
                    .entry("silent".into())
                    .or_default() += 1;
                let _ = e;
            }
            self.h10.canary_events.extend(ev);
            for c in self.h10.canaries.values_mut() {
                // A hold armed by a silence already reported ends when the
                // canary resumes; any hold ends after as many consecutive
                // clean deliveries as it takes failures to arm one (the path
                // has recovered).
                let resumed = std::mem::take(&mut c.resumed_after_silence);
                if (resumed || c.clean_streak >= cfg.canary_path_failures)
                    && let Some(u) = self.h10.path_until.get_mut(&c.path)
                {
                    *u = (*u).min(now - 1);
                }
            }
            for c in self.h10.canaries.values() {
                let hold = cfg.hold_intervals * c.interval_ns;
                if c.last_failure_ns != i64::MIN && now - c.last_failure_ns <= hold {
                    *out.entry(c.series).or_default() |= flags::DEGRADATION;
                }
                // Only a new failure arms or extends the path hold; clean
                // deliveries while old failures are still in the window do not.
                if c.newest_failed() && c.recent_failures() >= cfg.canary_path_failures {
                    let u = self
                        .h10
                        .path_until
                        .entry(c.path.clone())
                        .or_insert(i64::MIN);
                    if *u < now {
                        self.h10.stats.path_flags += 1;
                    }
                    *u = (*u).max(now + hold);
                }
            }
            let paths: Vec<String> = self
                .h10
                .path_until
                .iter()
                .filter(|(_, u)| **u >= now)
                .map(|(p, _)| p.clone())
                .collect();
            if !paths.is_empty() {
                for (&id, s) in &self.series {
                    if !s.ended && paths.contains(&path_of(&s.info)) {
                        *out.entry(id).or_default() |= flags::DEGRADATION;
                    }
                }
            }
        }
        // 2. Baselines and drift.
        if cfg.check_drift {
            let mut value_flag = Vec::new();
            for (&id, s) in &self.series {
                if s.ended {
                    continue;
                }
                if s.h10.drift_until >= now {
                    *out.entry(id).or_default() |= flags::DEGRADATION;
                }
                let hold = cfg.hold_intervals * s.info.interval_ns;
                if s.h10.value_alarm_ns != i64::MIN && now - s.h10.value_alarm_ns <= hold {
                    value_flag.push(id);
                }
            }
            // A value drift counts only when its component's other gauges
            // are steady: a real change (an outage, a load shift) moves them
            // together.
            for id in value_flag {
                let hold_of = |s: &crate::cold::St| cfg.hold_intervals * s.info.interval_ns;
                let quiet = self.topo.colocated(id).into_iter().all(|n| {
                    self.series.get(&n).is_none_or(|ns| {
                        ns.h10.value_alarm_ns == i64::MIN
                            || now - ns.h10.value_alarm_ns > hold_of(ns)
                    })
                });
                if quiet {
                    *out.entry(id).or_default() |= flags::DEGRADATION;
                }
            }
        }
        // 3. State memory.
        if cfg.check_state || cfg.check_drift {
            self.state_window(now, &cfg, out);
        }
    }

    fn state_window(&mut self, now: i64, cfg: &H10Config, out: &mut HashMap<Sid, u16>) {
        let next = *self
            .h10
            .state_next_ns
            .get_or_insert(now + cfg.state_window_ns);
        if now >= next {
            self.h10.state_next_ns = Some(next + cfg.state_window_ns);
            let mut by_path: BTreeMap<String, Vec<(Sid, SeriesWindow)>> = BTreeMap::new();
            let mut any_baseline = false;
            for (&id, s) in self.series.iter_mut() {
                if s.ended || !s.active(now) {
                    continue;
                }
                let w = SeriesWindow {
                    z: s.h10.win_z,
                    flags: s.h10.win_flags,
                };
                any_baseline |= w.z.iter().any(Option::is_some);
                by_path.entry(path_of(&s.info)).or_default().push((id, w));
                s.h10.win_z = [None; 3];
                s.h10.win_flags = 0;
            }
            if cfg.check_state && any_baseline {
                let start = *self.h10.state_start_ns.get_or_insert(now);
                let learning = now - start < cfg.state_learn_ns;
                for (path, ws) in by_path {
                    let v: Vec<SeriesWindow> = ws.iter().map(|(_, w)| *w).collect();
                    let x = state::embed(&v);
                    self.h10.stats.state_windows += 1;
                    if learning {
                        self.h10.state.remember(&x, "healthy", now);
                        self.h10.stats.states_stored += 1;
                        continue;
                    }
                    let label = self.h10.state.recall(&x, now).map(|(l, _)| l);
                    let run = self.h10.state_run.entry(path.clone()).or_default();
                    if label.as_deref().is_some_and(|l| l != "healthy") {
                        *run += 1;
                    } else {
                        *run = 0;
                    }
                    if *run >= 2 {
                        self.h10.stats.state_incidents += 1;
                        self.h10
                            .state_until
                            .insert(path.clone(), now + cfg.state_window_ns + 5 * SEC);
                        // Flag the path's series that contribute.
                        for (id, w) in &ws {
                            if w.z.iter().flatten().any(|z| *z >= 3.0)
                                && let Some(s) = self.series.get_mut(id)
                            {
                                s.h10.state_until = now + cfg.state_window_ns + 5 * SEC;
                            }
                        }
                    }
                }
            }
        }
        if cfg.check_state {
            for (&id, s) in &self.series {
                if !s.ended && s.h10.state_until >= now {
                    *out.entry(id).or_default() |= flags::DEGRADATION;
                }
            }
        }
    }

    /// Operator feedback on a flag of `series` (ADR 14 step 4): recorded as
    /// a sona trajectory and a causal edge; the series' drift thresholds
    /// move within `[h/2, 2h]`.
    pub fn feedback(&mut self, series: Sid, flag: u16, j: Judgement, now: i64) {
        let ctx: Vec<f32> = self
            .series
            .get(&series)
            .map(|s| {
                let w = SeriesWindow {
                    z: [0, 1, 2].map(|m| Some(s.h10.trk[m].last_z)),
                    flags: s.h10.win_flags,
                };
                state::embed(&[w])
            })
            .unwrap_or_default();
        self.h10.feedback.record(series, flag, j, &ctx, now);
        self.h10.stats.feedback += 1;
        let h = self.h10_h(series);
        if let Some(s) = self.series.get_mut(&series) {
            for t in s.h10.trk.iter_mut() {
                t.set_h(h);
            }
        }
    }

    /// The decision interval in force for a series (after feedback).
    pub fn drift_h(&self, series: Sid) -> f64 {
        self.h10_h(series)
    }
}
