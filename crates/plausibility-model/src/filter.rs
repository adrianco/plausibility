//! The model filter (ADR 15, docs/spec/model-filter.md): expected effects of
//! the actions the control filter allows against what the signals did,
//! prediction error per controller and its trend, and the eight model
//! hazards.

use crate::traits::{CANDIDATES, Contradiction, EffectLearner};
use plausibility_control::contract::{Contract, Direction, fill, glob, split_target};
use plausibility_control::effect::{BASELINE_NS, EFFECT_MIN_CONFIDENCE, EFFECT_WINDOW_NS};
use plausibility_control::filter::{Call, ControlFilter};
use plausibility_control::gate::{Evidence, Gate};
use plausibility_control::signals::SignalStore;
use plausibility_corpus::model_flags as mf;
use plausibility_corpus::{
    ControlDecision, ControlVerdict, EffectOrigin, Expected, ModelVerdict, OutputRecord,
    TruthRecord, VerdictSource,
};
use plausibility_memory::drift::CusumDrift;
use plausibility_memory::traits::Drift;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

const SEC: i64 = 1_000_000_000;

#[derive(Clone, Debug)]
pub struct ModelConfig {
    /// Energy at or above which a declared expectation is a mismatch
    /// (`x < 0.5`).
    pub mismatch_energy: f64,
    /// The same for a learned expectation (`x < 0.25`).
    pub learned_energy: f64,
    /// Magnitude of a declared effect that gives none.
    pub default_magnitude: f64,
    /// Confident samples needed in the baseline and the observation window.
    pub min_samples: usize,
    /// How often the missing-inputs check runs.
    pub check_period_ns: i64,
    /// Window of records the missing-inputs check looks at.
    pub input_window_ns: i64,
    /// How long inputs must be bad before they are reported.
    pub input_sustain_ns: i64,
    /// How long inputs must be healthy before an episode re-arms.
    pub input_rearm_ns: i64,
    /// A signal with no record for this long is absent.
    pub stale_ns: i64,
    /// Window in which calls on one target are compared (coordination).
    pub coordination_window_ns: i64,
    /// Time constant when the contract gives none and declares no effect.
    pub default_time_constant_ns: i64,
    /// Minimum interval between plan revisions when the contract declares no
    /// effect deadline.
    pub default_revision_interval_ns: i64,
    /// Prior of a calibrated controller's prediction error (CUSUM target).
    pub error_mean: f64,
    pub error_sigma: f64,
    /// CUSUM allowance and decision interval (ADR 14: k = 1, h = 10).
    pub cusum_k: f64,
    pub cusum_h: f64,
    /// Winsorising bound in sigmas.
    pub cusum_clip: f64,
    /// Horizon of an outcome recorded for learning, when no deadline is
    /// declared; also the deadline of a learned effect.
    pub learn_horizon_ns: i64,
    /// Expectations are kept in the contradiction graph this long.
    pub graph_keep_ns: i64,
}

impl Default for ModelConfig {
    fn default() -> Self {
        ModelConfig {
            mismatch_energy: 0.25,
            learned_energy: 0.5625,
            default_magnitude: 0.1,
            min_samples: 3,
            check_period_ns: 5 * SEC,
            input_window_ns: 60 * SEC,
            input_sustain_ns: 30 * SEC,
            input_rearm_ns: 60 * SEC,
            stale_ns: 120 * SEC,
            coordination_window_ns: 600 * SEC,
            default_time_constant_ns: 30 * SEC,
            default_revision_interval_ns: 300 * SEC,
            error_mean: 0.25,
            error_sigma: 0.25,
            cusum_k: 1.0,
            cusum_h: 10.0,
            cusum_clip: 3.0,
            learn_horizon_ns: 120 * SEC,
            graph_keep_ns: 3600 * SEC,
        }
    }
}

/// Candidate signals an outcome records, per target component.
pub const CANDIDATE_METRICS: [&str; CANDIDATES] = ["cpu_pct", "latency_ms", "throughput_rps"];

#[derive(Clone, Debug)]
struct Tracked {
    id: u64,
    at: i64,
    controller: String,
    action: String,
    target: String,
    signal: String,
    zone: String,
    direction: Direction,
    magnitude: f64,
    deadline_ns: i64,
    baseline: Option<f64>,
    origin: EffectOrigin,
    /// Direction of the action itself (contract), for supersession.
    act_dir: Direction,
}

#[derive(Clone, Debug)]
struct OutcomeWait {
    due: i64,
    at: i64,
    key: String,
    component: String,
    zone: String,
}

#[derive(Clone, Debug, Default)]
struct PlanState {
    version: String,
    revised_at: Option<i64>,
    changes: BTreeSet<(String, String)>,
    infrequent_reported: bool,
}

#[derive(Clone, Debug, Default)]
struct InputState {
    bad_since: Option<i64>,
    good_since: Option<i64>,
    reported: bool,
}

#[derive(Clone, Debug)]
struct Seen {
    at: i64,
    controller: String,
    target: String,
    versions: (String, String),
}

#[derive(Default)]
struct ControllerError {
    cusum: Option<CusumDrift>,
    upper: f64,
    energies: Vec<(i64, u64, f64)>,
}

pub struct ModelFilter<C: Contradiction, L: EffectLearner> {
    pub cfg: ModelConfig,
    contra: C,
    learner: L,
    contracts: HashMap<String, Contract>,
    targets: Vec<String>,
    names: HashMap<plausibility_corpus::SeriesId, (String, String)>,
    event_ns: HashMap<(String, String), i64>,
    tracked: Vec<Tracked>,
    outcomes: Vec<OutcomeWait>,
    plans: HashMap<String, PlanState>,
    errors: HashMap<String, ControllerError>,
    inputs: HashMap<(String, String, String), InputState>,
    seen: Vec<Seen>,
    deploy_at: HashMap<String, i64>,
    next_check: i64,
    next_id: u64,
    out: Vec<ModelVerdict>,
}

/// A contract action's or a call's expected effect, before tracking.
struct Want {
    signal: String,
    zone: String,
    direction: Direction,
    magnitude: f64,
    deadline_ns: i64,
    origin: EffectOrigin,
}

fn dir_name(d: Direction) -> &'static str {
    match d {
        Direction::Up => "up",
        Direction::Down => "down",
        Direction::None => "none",
    }
}

/// `component.zone` of a signal name read in a zone (`api.errors_total`, `b`).
fn place_of(signal: &str, zone: &str) -> String {
    let comp = signal.split('.').next().unwrap_or(signal);
    format!("{comp}.{zone}")
}

impl<C: Contradiction, L: EffectLearner> ModelFilter<C, L> {
    pub fn new(contracts: Vec<Contract>, contra: C, learner: L, cfg: ModelConfig) -> Self {
        let plans = contracts
            .iter()
            .map(|c| {
                (
                    c.controller.id.clone(),
                    PlanState {
                        version: c.controller.plan.version.clone(),
                        ..PlanState::default()
                    },
                )
            })
            .collect();
        ModelFilter {
            cfg,
            contra,
            learner,
            contracts: contracts
                .into_iter()
                .map(|c| (c.controller.id.clone(), c))
                .collect(),
            targets: Vec::new(),
            names: HashMap::new(),
            event_ns: HashMap::new(),
            tracked: Vec::new(),
            outcomes: Vec::new(),
            plans,
            errors: HashMap::new(),
            inputs: HashMap::new(),
            seen: Vec::new(),
            deploy_at: HashMap::new(),
            next_check: i64::MIN,
            next_id: 0,
            out: Vec::new(),
        }
    }

    pub fn learner(&self) -> &L {
        &self.learner
    }

    /// Declare the topology from a truth file: series names and the
    /// `component.zone` and `zone.<zone>` targets actions may name.
    pub fn declare_truth(&mut self, truth: &[TruthRecord]) {
        let mut targets = BTreeSet::new();
        for r in truth {
            if let TruthRecord::Series {
                series,
                name,
                zone,
                component,
                ..
            } = r
            {
                self.names.insert(*series, (name.clone(), zone.clone()));
                if matches!(component.as_str(), "api" | "fraud" | "payment") {
                    targets.insert(format!("{component}.{zone}"));
                    targets.insert(format!("zone.{zone}"));
                }
            }
        }
        self.targets = targets.into_iter().collect();
    }

    /// Feed one output record of the observability filter (event times for
    /// the age of a controller's view; values and confidences are read from
    /// the control filter's [`SignalStore`]).
    pub fn observe(&mut self, rec: &OutputRecord) {
        let ev = match rec {
            OutputRecord::Sample { event_ns, .. } => *event_ns,
            OutputRecord::Run { last_ns, .. } | OutputRecord::Summary { last_ns, .. } => *last_ns,
            OutputRecord::Missing { .. } => return,
        };
        if let Some(k) = self.names.get(&rec.series()) {
            let e = self.event_ns.entry(k.clone()).or_insert(i64::MIN);
            *e = (*e).max(ev);
        }
    }

    /// Verdicts produced so far, in production order.
    pub fn take(&mut self) -> Vec<ModelVerdict> {
        std::mem::take(&mut self.out)
    }

    /// (name, zone, min confidence 0..255) of the signals a controller reads
    /// for a target.
    fn reads(c: &Contract, target: &str) -> Vec<(String, String, u8)> {
        let zone = split_target(target).1;
        let mut v = Vec::new();
        for s in &c.signals {
            let Some(name) = fill(&s.name, target) else {
                continue;
            };
            let zones: Vec<&str> = match (s.scope, zone) {
                (plausibility_control::contract::Scope::Target, Some(z)) => vec![z],
                _ => vec!["a", "b", "c", "global"],
            };
            let min = (s.min_confidence * 255.0).round().clamp(0.0, 255.0) as u8;
            for z in zones {
                v.push((name.clone(), z.to_string(), min));
            }
        }
        v
    }

    fn time_constant(&self, c: &Contract) -> i64 {
        if let Some(t) = c.controller.time_constant_s {
            return (t * 1e9) as i64;
        }
        c.actions
            .iter()
            .filter_map(|a| a.expected_effect.as_ref())
            .map(|e| (e.deadline_s * 1e9) as i64 / 4)
            .min()
            .unwrap_or(self.cfg.default_time_constant_ns)
    }

    fn revision_interval(&self, c: &Contract) -> i64 {
        c.actions
            .iter()
            .filter_map(|a| a.expected_effect.as_ref())
            .map(|e| (e.deadline_s * 1e9) as i64)
            .max()
            .unwrap_or(self.cfg.default_revision_interval_ns)
    }

    #[allow(clippy::too_many_arguments)]
    fn verdict(
        &self,
        at_ns: i64,
        controller: &str,
        action: &str,
        target: &str,
        source: VerdictSource,
        flags: u8,
        reasons: Vec<String>,
    ) -> ModelVerdict {
        ModelVerdict {
            at_ns,
            controller: controller.into(),
            action: action.into(),
            target: target.into(),
            source,
            flags,
            hazards: mf::names(flags),
            reasons,
            expected: None,
            achieved: None,
            prediction_error: None,
            energy: None,
            contradiction: self.contradiction(controller),
            cusum: self.errors.get(controller).map(|e| e.upper),
        }
    }

    fn contradiction(&self, controller: &str) -> Option<f64> {
        let e = self.errors.get(controller)?;
        (!e.energies.is_empty())
            .then(|| e.energies.iter().map(|x| x.2).sum::<f64>() / e.energies.len() as f64)
    }

    /// A call the control filter has judged (`cv`); `params` are the call's
    /// own (truth `action` params or the MCP call's arguments); `executed`
    /// whether it went ahead (the simulator's recorded actions always did,
    /// whatever the control filter decided). Call after
    /// [`ControlFilter::evaluate`], so deploys are already recorded there.
    pub fn on_call<G: Gate, E: Evidence>(
        &mut self,
        call: &Call,
        params: &Value,
        cv: &ControlVerdict,
        executed: bool,
        cf: &ControlFilter<G, E>,
    ) {
        let now = call.at_ns;
        self.advance(now, &cf.signals);
        self.system_change(call, params);
        let mut flags = 0u8;
        let mut why = Vec::new();
        let contract = self.contracts.get(&call.controller).cloned();
        if let Some(c) = &contract {
            let (comp, _) = split_target(&call.target);
            // Missing updates: the plan's system version no longer deployed.
            if let Some(cn) = comp
                && let Some(pattern) = c.controller.plan.applies_to.get(cn)
                && let Some(v) = cf.deployed(&call.target)
                && !glob(pattern, v)
            {
                let deployed_at = self
                    .deploy_at
                    .get(&call.target)
                    .or_else(|| self.deploy_at.get(cn))
                    .copied()
                    .unwrap_or(i64::MIN);
                let revised = self
                    .plans
                    .get(&call.controller)
                    .and_then(|p| p.revised_at)
                    .is_some_and(|r| r >= deployed_at);
                if !revised {
                    flags |= mf::MISSING_UPDATES;
                    why.push(format!(
                        "model_missing_updates: {} {} written for {cn} {pattern}, {cn} {v} deployed since",
                        c.controller.plan.kind,
                        self.plans
                            .get(&call.controller)
                            .map_or(c.controller.plan.version.as_str(), |p| p.version.as_str())
                    ));
                }
            }
            // Delayed view and absent inputs at the call.
            let tc = self.time_constant(c);
            for (name, zone, _) in Self::reads(c, &call.target) {
                if cf.signals.id(&name, &zone).is_none() {
                    continue;
                }
                match self.event_ns.get(&(name.clone(), zone.clone())) {
                    Some(&ev) if now - ev > self.cfg.stale_ns => {
                        flags |= mf::MISSING_INPUTS;
                        why.push(format!(
                            "model_missing_inputs: newest {name} in {zone} is {} s old",
                            (now - ev) / SEC
                        ));
                    }
                    Some(&ev) if now - ev > tc => {
                        flags |= mf::DELAYED;
                        why.push(format!(
                            "model_updates_delayed: newest {name} in {zone} is {} s old, time constant {} s",
                            (now - ev) / SEC,
                            tc / SEC
                        ));
                    }
                    Some(_) => {}
                    None => {
                        flags |= mf::MISSING_INPUTS;
                        why.push(format!("model_missing_inputs: no {name} in {zone} yet"));
                    }
                }
            }
            // Coordination: the same controller on one target from different
            // versions, or controllers whose plans assume different versions.
            let versions = (
                call.controller_version
                    .clone()
                    .unwrap_or_else(|| c.controller.version.clone()),
                call.plan_version.clone().unwrap_or_else(|| {
                    self.plans
                        .get(&call.controller)
                        .map_or(c.controller.plan.version.clone(), |p| p.version.clone())
                }),
            );
            let w = self.cfg.coordination_window_ns;
            self.seen.retain(|s| now - s.at <= w);
            // Plan revisions are changes to a controller, not actions on a
            // process.
            let process = !call.target.starts_with("controller.");
            for s in &self.seen {
                if !process || s.target != call.target {
                    continue;
                }
                if s.controller == call.controller && s.versions != versions {
                    flags |= mf::COORDINATION;
                    why.push(format!(
                        "model_coordination: {} acted on {} {} s ago as {} / {}, now {} / {}",
                        s.controller,
                        s.target,
                        (now - s.at) / SEC,
                        s.versions.0,
                        s.versions.1,
                        versions.0,
                        versions.1
                    ));
                } else if s.controller != call.controller
                    && let Some(cn) = comp
                    && let Some(other) = self.contracts.get(&s.controller)
                    && let (Some(a), Some(b)) = (
                        c.controller.plan.applies_to.get(cn),
                        other.controller.plan.applies_to.get(cn),
                    )
                    && a != b
                {
                    flags |= mf::COORDINATION;
                    why.push(format!(
                        "model_coordination: {} assumes {cn} {a}, {} assumes {b}",
                        call.controller, s.controller
                    ));
                }
            }
            self.seen.push(Seen {
                at: now,
                controller: call.controller.clone(),
                target: call.target.clone(),
                versions,
            });
        }
        let v = self.verdict(
            now,
            &call.controller,
            &call.action,
            &call.target,
            VerdictSource::Call,
            flags,
            why,
        );
        self.out.push(v);
        if executed {
            self.supersede(call, contract.as_ref());
        }
        if cv.decision == ControlDecision::Allow {
            self.track(call, params, contract.as_ref(), &cf.signals);
        }
    }

    /// Plan revisions (`configure` on `controller.<id>`) and system changes
    /// (deploys, rollbacks).
    fn system_change(&mut self, call: &Call, params: &Value) {
        let now = call.at_ns;
        if call.action == "configure"
            && let Some(id) = call.target.strip_prefix("controller.")
        {
            let version = params
                .get("revision")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_string();
            let interval = self
                .contracts
                .get(id)
                .map(|c| self.revision_interval(c))
                .unwrap_or(self.cfg.default_revision_interval_ns);
            let st = self.plans.entry(id.to_string()).or_default();
            let prev = st.revised_at;
            let old = std::mem::replace(&mut st.version, version.clone());
            st.revised_at = Some(now);
            st.changes.clear();
            st.infrequent_reported = false;
            if let Some(p) = prev
                && now - p < interval
            {
                let v = self.verdict(
                    now,
                    id,
                    "configure",
                    &call.target,
                    VerdictSource::Timer,
                    mf::TOO_RAPID,
                    vec![format!(
                        "model_updates_too_rapid: plan {old} replaced by {version} after {} s, effects take up to {} s",
                        (now - p) / SEC,
                        interval / SEC
                    )],
                );
                self.out.push(v);
            }
            return;
        }
        let version = match call.action.as_str() {
            "deploy" => call.version.clone(),
            "rollback" => params
                .get("to_version")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        };
        let Some(version) = version else { return };
        let Some(comp) = split_target(&call.target).0 else {
            return;
        };
        self.deploy_at.insert(call.target.clone(), now);
        self.deploy_at.insert(comp.to_string(), now);
        let mut found = Vec::new();
        for (id, c) in &self.contracts {
            let Some(max) = c.controller.plan.max_changes else {
                continue;
            };
            let applies = &c.controller.plan.applies_to;
            if !applies.is_empty() && !applies.contains_key(comp) {
                continue;
            }
            let st = self.plans.entry(id.clone()).or_default();
            st.changes.insert((comp.to_string(), version.clone()));
            if st.changes.len() > max as usize && !st.infrequent_reported {
                st.infrequent_reported = true;
                found.push((id.clone(), st.version.clone(), st.changes.len(), max));
            }
        }
        found.sort();
        for (id, plan, n, max) in found {
            let v = self.verdict(
                now,
                &id,
                &call.action,
                &format!("controller.{id}"),
                VerdictSource::Timer,
                mf::INFREQUENT,
                vec![format!(
                    "model_updates_infrequent: {n} system changes since plan {plan} was revised, tolerates {max}"
                )],
            );
            self.out.push(v);
        }
    }

    /// An executed call undoes earlier actions on its target that it `ends`
    /// or that went the opposite way: their expected effects no longer
    /// hold, so they are dropped unjudged (with a verdict saying so).
    fn supersede(&mut self, call: &Call, c: Option<&Contract>) {
        let Some(spec) = c.and_then(|c| c.action(&call.action, &call.target)) else {
            return;
        };
        let mut gone = Vec::new();
        self.tracked.retain(|t| {
            let undone = t.target == call.target
                && t.at < call.at_ns
                && (spec.ends.as_deref() == Some(t.action.as_str())
                    || matches!(
                        (t.act_dir, spec.direction),
                        (Direction::Up, Direction::Down) | (Direction::Down, Direction::Up)
                    ));
            if undone {
                gone.push(t.clone());
            }
            !undone
        });
        for t in gone {
            let v = self.verdict(
                call.at_ns,
                &t.controller,
                &t.action,
                &t.target,
                VerdictSource::Timer,
                0,
                vec![format!(
                    "effect on {} in {} not judged: {} {} by {} {} s later",
                    t.signal,
                    t.zone,
                    call.action,
                    call.target,
                    call.controller,
                    (call.at_ns - t.at) / SEC
                )],
            );
            self.out.push(v);
        }
    }

    /// Start tracking the expected effects of an allowed call, and its
    /// outcome for learning.
    fn track(&mut self, call: &Call, params: &Value, c: Option<&Contract>, signals: &SignalStore) {
        let now = call.at_ns;
        let (comp, zone) = split_target(&call.target);
        let Some(zone) = zone else { return };
        let mut wants = Vec::new();
        if let Some(e) = c
            .and_then(|c| c.action(&call.action, &call.target))
            .and_then(|a| a.expected_effect.as_ref())
            && let Some(sig) = fill(&e.signal, &call.target)
        {
            wants.push(Want {
                signal: sig,
                zone: zone.to_string(),
                direction: e.direction,
                magnitude: e.magnitude,
                deadline_ns: (e.deadline_s * 1e9) as i64,
                origin: EffectOrigin::Contract,
            });
        }
        if let Some(e) = params.get("expected_effect")
            && let Some(sig) = e.get("signal").and_then(Value::as_str)
        {
            let direction = match e.get("direction").and_then(Value::as_str) {
                Some("up") => Direction::Up,
                Some("down") => Direction::Down,
                _ => Direction::None,
            };
            wants.push(Want {
                signal: fill(sig, &call.target).unwrap_or_else(|| sig.to_string()),
                zone: e
                    .get("zone")
                    .and_then(Value::as_str)
                    .unwrap_or(zone)
                    .to_string(),
                direction,
                magnitude: e
                    .get("magnitude")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.cfg.default_magnitude),
                deadline_ns: e
                    .get("deadline_s")
                    .and_then(Value::as_f64)
                    .map_or(self.cfg.learn_horizon_ns, |s| (s * 1e9) as i64),
                origin: EffectOrigin::Call,
            });
        }
        let component = comp.unwrap_or("api");
        let key = format!("{}/{}/{}", call.controller, call.action, component);
        if wants.is_empty()
            && let Some((i, sign, mag)) = self.learner.expect(&key)
        {
            wants.push(Want {
                signal: format!("{component}.{}", CANDIDATE_METRICS[i]),
                zone: zone.to_string(),
                direction: if sign > 0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                magnitude: mag,
                deadline_ns: self.cfg.learn_horizon_ns,
                origin: EffectOrigin::Learned,
            });
        }
        let act_dir = c
            .and_then(|c| c.action(&call.action, &call.target))
            .map_or(Direction::None, |a| a.direction);
        let mut horizon = self.cfg.learn_horizon_ns;
        for w in wants {
            if w.direction == Direction::None || w.magnitude <= 0.0 {
                continue;
            }
            if w.origin != EffectOrigin::Learned {
                horizon = horizon.max(w.deadline_ns);
            }
            self.next_id += 1;
            let baseline = Self::window_mean(
                signals,
                &w.signal,
                &w.zone,
                now - BASELINE_NS,
                now,
                self.cfg.min_samples,
            );
            self.tracked.push(Tracked {
                id: self.next_id,
                at: now,
                controller: call.controller.clone(),
                action: call.action.clone(),
                target: call.target.clone(),
                signal: w.signal,
                zone: w.zone,
                direction: w.direction,
                magnitude: w.magnitude,
                deadline_ns: w.deadline_ns,
                baseline,
                origin: w.origin,
                act_dir,
            });
        }
        self.outcomes.push(OutcomeWait {
            due: now + horizon,
            at: now,
            key,
            component: component.to_string(),
            zone: zone.to_string(),
        });
    }

    /// Confidence-weighted mean of confident samples in a window, if there
    /// are enough of them.
    fn window_mean(
        signals: &SignalStore,
        name: &str,
        zone: &str,
        from: i64,
        to: i64,
        min_samples: usize,
    ) -> Option<f64> {
        signals
            .weighted_mean(name, zone, from, to, EFFECT_MIN_CONFIDENCE)
            .filter(|(_, _, n)| *n >= min_samples)
            .map(|(m, _, _)| m)
    }

    /// Advance stream time: judge effects whose deadline has passed, record
    /// outcomes for learning, and check inputs.
    pub fn advance(&mut self, now: i64, signals: &SignalStore) {
        self.judge_due(now, signals);
        self.learn_due(now, signals);
        if now >= self.next_check {
            self.next_check = if self.next_check == i64::MIN {
                now + self.cfg.check_period_ns
            } else {
                self.next_check
                    + self.cfg.check_period_ns
                        * ((now - self.next_check) / self.cfg.check_period_ns + 1)
            };
            self.check_inputs(now, signals);
        }
    }

    fn judge_due(&mut self, now: i64, signals: &SignalStore) {
        let mut due: Vec<Tracked> = Vec::new();
        self.tracked.retain(|t| {
            if t.at + t.deadline_ns <= now {
                due.push(t.clone());
                false
            } else {
                true
            }
        });
        due.sort_by_key(|t| (t.at + t.deadline_ns, t.id));
        for t in due {
            let at = t.at + t.deadline_ns;
            let obs = Self::window_mean(
                signals,
                &t.signal,
                &t.zone,
                at - EFFECT_WINDOW_NS,
                at,
                self.cfg.min_samples,
            );
            let expected = Expected {
                signal: t.signal.clone(),
                zone: t.zone.clone(),
                direction: dir_name(t.direction).into(),
                magnitude: t.magnitude,
                deadline_s: t.deadline_ns as f64 / 1e9,
                origin: t.origin,
            };
            let (Some(base), Some(obs)) = (t.baseline.filter(|b| *b != 0.0), obs) else {
                let mut v = self.verdict(
                    at,
                    &t.controller,
                    &t.action,
                    &t.target,
                    VerdictSource::Timer,
                    0,
                    vec![format!(
                        "effect on {} in {} unknown: too few confident samples",
                        t.signal, t.zone
                    )],
                );
                v.expected = Some(expected);
                self.out.push(v);
                continue;
            };
            let change = (obs - base) / base.abs();
            let achieved = match t.direction {
                Direction::Down => -change,
                _ => change,
            };
            let x = (achieved / t.magnitude).clamp(-1.0, 1.0);
            let energy = self.contra.judge(t.id, x);
            let error = 1.0 - x;
            let learned = t.origin == EffectOrigin::Learned;
            let threshold = if learned {
                self.cfg.learned_energy
            } else {
                self.cfg.mismatch_energy
            };
            let mut flags = 0u8;
            let mut why = Vec::new();
            if energy >= threshold {
                flags |= mf::MISMATCH;
                why.push(format!(
                    "model_mismatch: expected {} {} {:.0} % within {} s ({:?}), observed {:+.1} % (energy {energy:.2})",
                    t.signal,
                    dir_name(t.direction),
                    t.magnitude * 100.0,
                    t.deadline_ns / SEC,
                    t.origin,
                    change * 100.0
                ));
            }
            // Degradation: CUSUM of prediction error per controller; learned
            // expectations count half.
            let cfg = self.cfg.clone();
            let ce = self.errors.entry(t.controller.clone()).or_default();
            let fed = if learned {
                cfg.error_mean + (error - cfg.error_mean) / 2.0
            } else {
                error
            };
            let cusum = ce.cusum.get_or_insert_with(|| {
                CusumDrift::new(
                    cfg.error_mean,
                    cfg.error_sigma,
                    cfg.cusum_k,
                    cfg.cusum_h,
                    cfg.cusum_clip,
                    true,
                )
            });
            let z = cusum
                .z(fed)
                .clamp(-cfg.cusum_clip, cfg.cusum_clip);
            ce.upper = (ce.upper + z - cfg.cusum_k).max(0.0);
            if cusum.update(fed).is_some() {
                flags |= mf::DEGRADATION;
                why.push(format!(
                    "model_degradation: prediction error of {} trending up (CUSUM above {})",
                    t.controller, cfg.cusum_h
                ));
                ce.upper = 0.0;
            }
            ce.energies.push((at, t.id, energy));
            let keep = cfg.graph_keep_ns;
            let mut old = Vec::new();
            ce.energies.retain(|e| {
                if at - e.0 > keep {
                    old.push(e.1);
                    false
                } else {
                    true
                }
            });
            for id in old {
                self.contra.forget(id);
            }
            let mut v = self.verdict(
                at,
                &t.controller,
                &t.action,
                &t.target,
                VerdictSource::Timer,
                flags,
                why,
            );
            v.expected = Some(expected);
            v.achieved = Some(achieved);
            v.prediction_error = Some(error);
            v.energy = Some(energy);
            self.out.push(v);
        }
    }

    fn learn_due(&mut self, now: i64, signals: &SignalStore) {
        let mut due = Vec::new();
        self.outcomes.retain(|o| {
            if o.due <= now {
                due.push(o.clone());
                false
            } else {
                true
            }
        });
        for o in due {
            let mut changes = [0.0f32; CANDIDATES];
            let mut ok = true;
            for (i, m) in CANDIDATE_METRICS.iter().enumerate() {
                let name = format!("{}.{m}", o.component);
                let base = Self::window_mean(
                    signals,
                    &name,
                    &o.zone,
                    o.at - BASELINE_NS,
                    o.at,
                    self.cfg.min_samples,
                );
                let obs = Self::window_mean(
                    signals,
                    &name,
                    &o.zone,
                    o.due - EFFECT_WINDOW_NS,
                    o.due,
                    self.cfg.min_samples,
                );
                match (base.filter(|b| *b != 0.0), obs) {
                    (Some(b), Some(x)) => changes[i] = (((x - b) / b.abs()) as f32).clamp(-1.0, 1.0),
                    _ => ok = false,
                }
            }
            if ok {
                self.learner.record(&o.key, changes);
            }
        }
    }

    /// Missing inputs: a signal a controller reads, for a target its actions
    /// cover, absent or mostly below its minimum confidence for a sustained
    /// period.
    fn check_inputs(&mut self, now: i64, signals: &SignalStore) {
        let mut reads: BTreeSet<(String, String, String, u8)> = BTreeSet::new();
        for (id, c) in &self.contracts {
            for t in &self.targets {
                if !c.actions.iter().any(|a| glob(&a.target, t)) {
                    continue;
                }
                for (name, zone, min) in Self::reads(c, t) {
                    reads.insert((id.clone(), name, zone, min));
                }
            }
        }
        let mut found = Vec::new();
        for (id, name, zone, min) in reads {
            let Some((n, low, last)) =
                signals.health(&name, &zone, now, self.cfg.input_window_ns, min)
            else {
                continue;
            };
            // Not yet started: nothing to judge.
            if last.is_none() {
                continue;
            }
            let bad = n == 0 || low * 2 > n;
            let st = self
                .inputs
                .entry((id.clone(), name.clone(), zone.clone()))
                .or_default();
            if bad {
                st.good_since = None;
                let since = *st.bad_since.get_or_insert(now);
                if !st.reported && now - since >= self.cfg.input_sustain_ns {
                    st.reported = true;
                    let what = if n == 0 {
                        format!(
                            "no record for {} s",
                            last.map_or(0, |l| (now - l) / SEC)
                        )
                    } else {
                        format!(
                            "{low} of {n} records in the last {} s below confidence {min}",
                            self.cfg.input_window_ns / SEC
                        )
                    };
                    found.push((id.clone(), name.clone(), zone.clone(), what));
                }
            } else if st.bad_since.is_some() {
                let g = *st.good_since.get_or_insert(now);
                if now - g >= self.cfg.input_rearm_ns {
                    *st = InputState::default();
                }
            }
        }
        for (id, name, zone, what) in found {
            let v = self.verdict(
                now,
                &id,
                "",
                &place_of(&name, &zone),
                VerdictSource::Timer,
                mf::MISSING_INPUTS,
                vec![format!("model_missing_inputs: {id} reads {name} in {zone}: {what}")],
            );
            self.out.push(v);
        }
    }
}
