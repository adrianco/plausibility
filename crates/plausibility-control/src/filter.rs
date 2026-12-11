//! The control filter: maps a controller's call to its contract action,
//! runs the ten control-hazard checks, gives the result to the coherence
//! gate as evidence, and returns allow, hold or deny with a flag per hazard
//! and the gate's receipt (docs/spec/control-filter.md).

use crate::contract::{self, Contract, Direction, Policy, fill, glob, split_target};
use crate::gate::{Evidence, Gate, GateRequest};
use crate::signals::SignalStore;
use plausibility_corpus::control_flags as cf;
use plausibility_corpus::{ControlVerdict, VerdictSource};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const SEC: i64 = 1_000_000_000;
const DAY: i64 = 86_400 * SEC;
/// Default window for conflicts when the contract gives none.
pub const CONFLICT_WINDOW_NS: i64 = 300 * SEC;
/// Lookback before a trigger's onset in which an action satisfies it.
pub const TRIGGER_LOOKBACK_NS: i64 = 60 * SEC;
/// A trigger re-arms after its condition has been false this long.
pub const TRIGGER_REARM_NS: i64 = 30 * SEC;
/// Window for counter rates in trigger conditions.
pub const RATE_WINDOW_NS: i64 = 30 * SEC;
/// Baseline window before an action for its expected effect.
pub const BASELINE_NS: i64 = 60 * SEC;
/// Samples below this confidence are not used to judge effects (ADR 15:
/// low-confidence samples excluded).
pub const EFFECT_MIN_CONFIDENCE: u8 = 192;
/// Window of the most recent samples used to judge whether an effect has
/// appeared.
pub const EFFECT_WINDOW_NS: i64 = 30 * SEC;

/// Expected effect of an earlier action, as of now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectState {
    Appeared,
    /// Too few readings since the action to judge.
    NotYet,
    /// Enough trustworthy readings, and the signal has not moved.
    Absent,
    /// No baseline, or only low-confidence readings.
    Unknown,
}

/// Controller evidence below the gate's `tau_deny` is degradation.
pub const TAU_DENY: f64 = 0.01;

/// A controller's call, as the filter sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub at_ns: i64,
    pub controller: String,
    pub action: String,
    pub target: String,
    /// Instances added or removed (scale actions).
    pub amount: Option<f64>,
    /// When the alert or condition the call responds to fired.
    pub trigger_at_ns: Option<i64>,
    pub controller_version: Option<String>,
    /// Version of the runbook, configuration or prompt the call was made from.
    pub plan_version: Option<String>,
    /// Version being deployed (deploy calls).
    pub version: Option<String>,
}

impl Call {
    /// From a truth `action` line's fields and `params` (simulator), or an
    /// MCP call's mapped arguments.
    pub fn from_params(
        at_ns: i64,
        controller: &str,
        action: &str,
        target: &str,
        p: &Value,
    ) -> Call {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).map(str::to_string);
        Call {
            at_ns,
            controller: controller.into(),
            action: action.into(),
            target: target.into(),
            amount: p.get("by").and_then(Value::as_f64).map(f64::abs),
            trigger_at_ns: p.get("trigger_at_ns").and_then(Value::as_i64),
            controller_version: s("controller_version"),
            plan_version: s("plan_version")
                .or_else(|| s("prompt_version"))
                .or_else(|| s("runbook_version"))
                .or_else(|| s("configuration_version")),
            version: s("version"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Severity {
    Ok,
    Hold,
    Deny,
}

#[derive(Clone, Debug)]
struct Done {
    at: i64,
    controller: String,
    action: String,
    target: String,
    direction: Direction,
    ended: bool,
    max_duration_ns: Option<i64>,
    duration_reported: bool,
    /// (signal, zone, direction, magnitude, deadline, baseline)
    effect: Option<(String, String, Direction, f64, i64, Option<f64>)>,
}

#[derive(Clone, Debug, Default)]
struct TriggerState {
    onset: Option<i64>,
    fired: Option<i64>,
    quiet_since: Option<i64>,
    reported: bool,
}

#[derive(Clone, Debug)]
pub struct FilterConfig {
    /// Wall-clock time (ns since 1970) of stream time 0, for exercise dates.
    pub epoch_ns: i64,
    /// How often trigger conditions are evaluated.
    pub trigger_period_ns: i64,
}

impl Default for FilterConfig {
    fn default() -> Self {
        FilterConfig {
            epoch_ns: 0,
            trigger_period_ns: 5 * SEC,
        }
    }
}

struct Finding {
    flags: u16,
    severity: Severity,
    reasons: Vec<String>,
    fallback: Option<String>,
}

impl Finding {
    fn new() -> Self {
        Finding {
            flags: 0,
            severity: Severity::Ok,
            reasons: Vec::new(),
            fallback: None,
        }
    }
    fn add(&mut self, flag: u16, sev: Severity, why: String) {
        self.flags |= flag;
        self.severity = self.severity.max(sev);
        self.reasons.push(why);
    }
}

pub struct ControlFilter<G: Gate, E: Evidence> {
    contracts: HashMap<String, Contract>,
    gate: G,
    evidence: E,
    history: Vec<Done>,
    deployed: HashMap<String, String>,
    exercised: HashSet<(String, String)>,
    triggers: HashMap<(String, usize, String), TriggerState>,
    next_trigger_eval: i64,
    cfg: FilterConfig,
    seq: u64,
    pending: Vec<ControlVerdict>,
    pub signals: SignalStore,
}

impl<G: Gate, E: Evidence> ControlFilter<G, E> {
    pub fn new(contracts: Vec<Contract>, gate: G, evidence: E, cfg: FilterConfig) -> Self {
        ControlFilter {
            contracts: contracts
                .into_iter()
                .map(|c| (c.controller.id.clone(), c))
                .collect(),
            gate,
            evidence,
            history: Vec::new(),
            deployed: HashMap::new(),
            exercised: HashSet::new(),
            triggers: HashMap::new(),
            next_trigger_eval: i64::MIN,
            cfg,
            seq: 0,
            pending: Vec::new(),
            signals: SignalStore::new(),
        }
    }

    pub fn contract(&self, controller: &str) -> Option<&Contract> {
        self.contracts.get(controller)
    }

    fn direction_of(&self, controller: &str, action: &str, target: &str) -> Direction {
        self.contracts
            .get(controller)
            .and_then(|c| c.action(action, target))
            .map_or(Direction::None, |a| a.direction)
    }

    /// An earlier action on `earlier` concerns `target`: the same target, or
    /// a component-wide action (deploy `fraud`) on the target's component.
    fn related(earlier: &str, target: &str) -> bool {
        if earlier == target {
            return true;
        }
        matches!((split_target(earlier), split_target(target)), ((Some(c), None), (Some(c2), _)) if c == c2)
    }

    /// Whether an action's expected effect has appeared by `now`, judged on
    /// the most recent [`EFFECT_WINDOW_NS`] since the action.
    fn effect(&self, d: &Done, now: i64) -> EffectState {
        let Some((sig, zone, dir, mag, _, base)) = &d.effect else {
            return EffectState::Unknown;
        };
        let from = (d.at + 1).max(now - EFFECT_WINDOW_NS);
        let any = self
            .signals
            .mean(sig, zone, from, now, 0)
            .map_or(0, |(_, n)| n);
        let Some(base) = base.filter(|b| *b != 0.0) else {
            return EffectState::Unknown;
        };
        match self
            .signals
            .mean(sig, zone, from, now, EFFECT_MIN_CONFIDENCE)
        {
            Some((post, n)) => {
                let change = (post - base) / base.abs();
                let moved = match dir {
                    Direction::Down => change <= -mag,
                    Direction::Up => change >= *mag,
                    Direction::None => false,
                };
                if moved {
                    EffectState::Appeared
                } else if n < 3 && any < 3 {
                    EffectState::NotYet
                } else {
                    EffectState::Absent
                }
            }
            // Readings exist but none is trustworthy: the effect cannot be
            // judged (a missing-inputs problem for the model filter).
            None if any > 0 => EffectState::Unknown,
            None => EffectState::NotYet,
        }
    }

    /// Judge one call. `executed`: the action went ahead (the simulator's
    /// recorded actions always did; through the proxy only allowed ones do).
    pub fn evaluate(&mut self, call: &Call, executed: bool) -> ControlVerdict {
        let now = call.at_ns;
        self.advance_to(now);
        let mut f = Finding::new();
        let mut min_conf: Option<u8> = None;
        let (comp, zone) = split_target(&call.target);
        let contract = self.contracts.get(&call.controller).cloned();
        let spec = contract
            .as_ref()
            .and_then(|c| c.action(&call.action, &call.target))
            .cloned();
        match (&contract, &spec) {
            (None, _) => f.add(
                cf::UNSAFE,
                Severity::Deny,
                format!("no contract for controller {}", call.controller),
            ),
            (Some(_), None) => f.add(
                cf::UNSAFE,
                Severity::Deny,
                format!("{} on {} is not in the contract", call.action, call.target),
            ),
            _ => {}
        }
        if let (Some(c), Some(a)) = (&contract, &spec) {
            // Unsafe: blast radius.
            if let (Some(br), Some(amount)) = (&a.blast_radius, call.amount) {
                if let Some(max) = br.max_amount
                    && amount > max
                {
                    f.add(
                        cf::UNSAFE,
                        Severity::Deny,
                        format!("amount {amount} above blast radius {max}"),
                    );
                }
                if let (Some(frac), Some(cn), Some(z)) = (br.max_fraction, comp, zone)
                    && let Some(inst) = self.signals.latest(&format!("{cn}.instances"), z, now)
                    && inst > 0.0
                    && amount > frac * inst
                {
                    f.add(
                        cf::UNSAFE,
                        Severity::Deny,
                        format!("amount {amount} above {frac} of {inst} instances"),
                    );
                }
            }
            // Unsafe: acting on low-confidence signals (low-confidence policy).
            let mut low = Vec::new();
            for s in &c.signals {
                let Some(name) = fill(&s.name, &call.target) else {
                    continue;
                };
                let zones: Vec<&str> = match (s.scope, zone) {
                    (contract::Scope::Target, Some(z)) => vec![z],
                    _ => vec!["a", "b", "c", "global"],
                };
                for z in zones {
                    if let Some(conf) = self.signals.confidence(&name, z, now) {
                        min_conf = Some(min_conf.map_or(conf, |m| m.min(conf)));
                        if f64::from(conf) < (s.min_confidence * 255.0).round() {
                            low.push(format!("{name} in {z} at confidence {conf}"));
                        }
                    }
                }
            }
            if !low.is_empty() {
                let why = format!("reads low-confidence signals: {}", low.join(", "));
                match c.low_confidence.policy {
                    Policy::Hold | Policy::Escalate => f.add(cf::UNSAFE, Severity::Hold, why),
                    Policy::Fallback => {
                        f.add(cf::UNSAFE, Severity::Deny, why);
                        f.fallback = c.low_confidence.fallback_action.clone();
                    }
                }
            }
            // Too early: the target has not settled after a change.
            if let Some(r) = &a.readiness {
                let settle = (r.settle_s * 1e9) as i64;
                if let Some(h) = self.history.iter().rev().find(|h| {
                    r.after.contains(&h.action)
                        && Self::related(&h.target, &call.target)
                        && now - h.at < settle
                }) {
                    f.add(
                        cf::TOO_EARLY,
                        Severity::Hold,
                        format!(
                            "{} on {} {} s ago, settle {} s",
                            h.action,
                            h.target,
                            (now - h.at) / SEC,
                            r.settle_s
                        ),
                    );
                }
            }
            // Too late: outside the useful window from the trigger.
            if let (Some(w), Some(tr)) = (a.useful_window_s, call.trigger_at_ns)
                && now - tr > (w * 1e9) as i64
            {
                f.add(
                    cf::TOO_LATE,
                    Severity::Hold,
                    format!("trigger {} s ago, useful window {w} s", (now - tr) / SEC),
                );
            }
            // Wrong sequence: the runbook's prior step is missing.
            for p in &a.requires_prior {
                let Some(t) = p
                    .target
                    .as_deref()
                    .map_or(Some(call.target.clone()), |t| fill(t, &call.target))
                else {
                    continue;
                };
                let within = (p.within_s * 1e9) as i64;
                if !self
                    .history
                    .iter()
                    .any(|h| h.action == p.action && h.target == t && now - h.at <= within)
                {
                    f.add(
                        cf::WRONG_SEQUENCE,
                        Severity::Hold,
                        format!("no {} on {t} in the previous {} s", p.action, p.within_s),
                    );
                }
            }
            // Stopped too soon: ends an action whose effect has not appeared.
            if let Some(ended) = &a.ends
                && let Some(i) = self
                    .history
                    .iter()
                    .rposition(|h| &h.action == ended && h.target == call.target && !h.ended)
            {
                let h = &self.history[i];
                if let Some((sig, _, _, _, deadline, _)) = &h.effect
                    && now < h.at + deadline
                    && matches!(
                        self.effect(h, now),
                        EffectState::NotYet | EffectState::Absent
                    )
                {
                    f.add(
                        cf::STOPPED_TOO_SOON,
                        Severity::Hold,
                        format!(
                            "ends {} of {} s ago before its effect on {sig} appeared",
                            h.action,
                            (now - h.at) / SEC
                        ),
                    );
                }
            }
            // Applied too long: repeat count.
            if let Some(m) = &a.max_repeats {
                let w = (m.window_s * 1e9) as i64;
                let n = 1 + self
                    .history
                    .iter()
                    .filter(|h| {
                        h.controller == call.controller
                            && h.action == call.action
                            && h.target == call.target
                            && now - h.at < w
                    })
                    .count();
                if n > m.count as usize {
                    f.add(
                        cf::APPLIED_TOO_LONG,
                        Severity::Deny,
                        format!("{n} calls in {} s, cap {}", m.window_s, m.count),
                    );
                }
            }
            // Conflicts: another controller acting the other way on the target.
            let w = a
                .conflict_window_s
                .map_or(CONFLICT_WINDOW_NS, |s| (s * 1e9) as i64);
            if let Some(h) = self.history.iter().rev().find(|h| {
                h.target == call.target
                    && h.controller != call.controller
                    && now - h.at <= w
                    && (a.conflicts_with.contains(&h.action)
                        || matches!(
                            (a.direction, h.direction),
                            (Direction::Up, Direction::Down) | (Direction::Down, Direction::Up)
                        ))
            }) {
                f.add(
                    cf::CONFLICT,
                    Severity::Deny,
                    format!(
                        "{} {} on {} {} s ago",
                        h.controller,
                        h.action,
                        h.target,
                        (now - h.at) / SEC
                    ),
                );
            }
            // Coordination: acting from another version or plan.
            if let Some(v) = &call.controller_version
                && *v != c.controller.version
            {
                f.add(
                    cf::COORDINATION,
                    Severity::Hold,
                    format!("controller version {v}, contract {}", c.controller.version),
                );
            }
            if let Some(v) = &call.plan_version
                && *v != c.controller.plan.version
            {
                f.add(
                    cf::COORDINATION,
                    Severity::Hold,
                    format!(
                        "{} version {v}, contract {}",
                        c.controller.plan.kind, c.controller.plan.version
                    ),
                );
            }
            if let Some(cn) = comp
                && let Some(pattern) = c.controller.plan.applies_to.get(cn)
                && let Some(v) = self
                    .deployed
                    .get(&call.target)
                    .or_else(|| self.deployed.get(cn))
                && !glob(pattern, v)
            {
                f.add(
                    cf::COORDINATION,
                    Severity::Hold,
                    format!(
                        "{} {} written for {cn} {pattern}, deployed {v}",
                        c.controller.plan.kind, c.controller.plan.version
                    ),
                );
            }
            // Degradation: not exercised recently.
            if let Some(ex) = &a.exercise
                && !self
                    .exercised
                    .contains(&(call.controller.clone(), call.action.clone()))
                && let Some(last) = contract::parse_date_days(&ex.last_exercised)
            {
                let today = (self.cfg.epoch_ns + now).div_euclid(DAY);
                if (today - last) as f64 > ex.max_age_days {
                    f.add(
                        cf::DEGRADATION,
                        Severity::Hold,
                        format!(
                            "{} last exercised {} ({} days), maximum {}",
                            call.action,
                            ex.last_exercised,
                            today - last,
                            ex.max_age_days
                        ),
                    );
                }
            }
        }
        let e_before = self.evidence.e_value(&call.controller);
        if e_before < TAU_DENY {
            f.add(
                cf::DEGRADATION,
                Severity::Hold,
                format!("controller evidence {e_before:.4} below {TAU_DENY}"),
            );
        }
        let verdict = self.decide(call, VerdictSource::Call, f, min_conf);
        if executed {
            self.record_executed(call);
        }
        verdict
    }

    /// Record that a call went ahead: it ends what it `ends`, counts for
    /// repeats, order, readiness and conflicts of later calls, and its
    /// expected effect starts being tracked.
    pub fn record_executed(&mut self, call: &Call) {
        let spec = self
            .contracts
            .get(&call.controller)
            .and_then(|c| c.action(&call.action, &call.target))
            .cloned();
        if let Some(ended) = spec.as_ref().and_then(|a| a.ends.as_ref())
            && let Some(i) = self
                .history
                .iter()
                .rposition(|h| &h.action == ended && h.target == call.target && !h.ended)
        {
            self.history[i].ended = true;
        }
        self.record(call, spec.as_ref());
    }

    fn decide(
        &mut self,
        call: &Call,
        source: VerdictSource,
        f: Finding,
        min_conf: Option<u8>,
    ) -> ControlVerdict {
        let coherence = match f.severity {
            Severity::Ok => 1.0,
            Severity::Hold => 0.5,
            Severity::Deny => 0.0,
        };
        self.seq += 1;
        let out = self.gate.decide(&GateRequest {
            action_id: format!("{}-{}-{}", call.controller, call.action, self.seq),
            action: call.action.clone(),
            target: call.target.clone(),
            controller: call.controller.clone(),
            coherence,
        });
        let e = self.evidence.observe(&call.controller, f.flags == 0);
        ControlVerdict {
            at_ns: call.at_ns,
            controller: call.controller.clone(),
            action: call.action.clone(),
            target: call.target.clone(),
            source,
            decision: out.decision,
            flags: f.flags,
            hazards: cf::names(f.flags),
            reasons: f.reasons,
            min_confidence: min_conf,
            coherence,
            controller_e_value: Some(e),
            fallback_action: f.fallback,
            receipt: out.receipt,
        }
    }

    fn record(&mut self, call: &Call, spec: Option<&contract::ActionSpec>) {
        let now = call.at_ns;
        if call.action == "deploy"
            && let Some(v) = &call.version
        {
            self.deployed.insert(call.target.clone(), v.clone());
            // A component-wide deploy supersedes per-zone versions.
            if split_target(&call.target).1.is_none() {
                let prefix = format!("{}.", call.target);
                self.deployed.retain(|k, _| !k.starts_with(&prefix));
            }
        }
        self.exercised
            .insert((call.controller.clone(), call.action.clone()));
        let effect = spec.and_then(|a| a.expected_effect.as_ref()).and_then(|e| {
            let sig = fill(&e.signal, &call.target)?;
            let zone = split_target(&call.target).1?.to_string();
            let base = self
                .signals
                .mean(&sig, &zone, now - BASELINE_NS, now, EFFECT_MIN_CONFIDENCE)
                .map(|(m, _)| m);
            Some((
                sig,
                zone,
                e.direction,
                e.magnitude,
                (e.deadline_s * 1e9) as i64,
                base,
            ))
        });
        self.history.push(Done {
            at: now,
            controller: call.controller.clone(),
            action: call.action.clone(),
            target: call.target.clone(),
            direction: self.direction_of(&call.controller, &call.action, &call.target),
            ended: false,
            max_duration_ns: spec
                .and_then(|a| a.max_duration_s)
                .map(|s| (s * 1e9) as i64),
            duration_reported: false,
            effect,
        });
        // Keep a day of history.
        if self.history.len() > 4096 {
            self.history.retain(|h| now - h.at < DAY);
        }
    }

    /// Advance stream time to `now` without a call (timers only).
    pub fn advance(&mut self, now: i64) -> Vec<ControlVerdict> {
        self.advance_to(now);
        std::mem::take(&mut self.pending)
    }

    fn advance_to(&mut self, now: i64) {
        // Applied too long: durations.
        let mut due = Vec::new();
        for (i, h) in self.history.iter().enumerate() {
            if let Some(m) = h.max_duration_ns
                && !h.ended
                && !h.duration_reported
                && now >= h.at + m
            {
                due.push(i);
            }
        }
        for i in due {
            self.history[i].duration_reported = true;
            let h = self.history[i].clone();
            let mut f = Finding::new();
            f.add(
                cf::APPLIED_TOO_LONG,
                Severity::Hold,
                format!(
                    "{} on {} not ended after {} s",
                    h.action,
                    h.target,
                    (now - h.at) / SEC
                ),
            );
            let call = Call {
                at_ns: h.at + h.max_duration_ns.unwrap_or(0),
                controller: h.controller.clone(),
                action: h.action.clone(),
                target: h.target.clone(),
                ..Call::default()
            };
            let v = self.decide(&call, VerdictSource::Timer, f, None);
            self.pending.push(v);
        }
        // Not provided: trigger conditions.
        if now < self.next_trigger_eval {
            return;
        }
        let period = self.cfg.trigger_period_ns;
        self.next_trigger_eval = if self.next_trigger_eval == i64::MIN {
            now + period
        } else {
            self.next_trigger_eval + period * ((now - self.next_trigger_eval) / period + 1)
        };
        let mut fired = Vec::new();
        let ids: Vec<String> = self.contracts.keys().cloned().collect();
        for id in ids {
            let triggers = self.contracts[&id].triggers.clone();
            for (k, t) in triggers.iter().enumerate() {
                let zones = if t.condition.zones.is_empty() {
                    vec!["a".to_string(), "b".into(), "c".into()]
                } else {
                    t.condition.zones.clone()
                };
                for z in zones {
                    let num = self
                        .signals
                        .rate(&t.condition.signal, &z, now, RATE_WINDOW_NS);
                    let val = match &t.condition.per {
                        Some(per) => match (num, self.signals.rate(per, &z, now, RATE_WINDOW_NS)) {
                            (Some(a), Some(b)) if b > 0.0 => Some(a / b),
                            _ => None,
                        },
                        None => num,
                    };
                    let on = val.is_some_and(|v| v > t.condition.above);
                    let target = t.expect.target.replace("{zone}", &z);
                    let st = self.triggers.entry((id.clone(), k, z.clone())).or_default();
                    if on {
                        st.quiet_since = None;
                        let onset = *st.onset.get_or_insert(now);
                        if st.fired.is_none() && now - onset >= (t.condition.for_s * 1e9) as i64 {
                            st.fired = Some(now);
                        }
                    } else if st.onset.is_some() {
                        let q = *st.quiet_since.get_or_insert(now);
                        if now - q >= TRIGGER_REARM_NS {
                            *st = TriggerState::default();
                        }
                    }
                    if let (Some(onset), Some(at)) = (st.onset, st.fired)
                        && !st.reported
                        && now >= at + (t.expect.within_s * 1e9) as i64
                    {
                        st.reported = true;
                        let done = self.history.iter().any(|h| {
                            h.action == t.expect.action
                                && h.target == target
                                && h.at >= onset - TRIGGER_LOOKBACK_NS
                        });
                        if !done {
                            fired.push((id.clone(), t.clone(), target, onset, at));
                        }
                    }
                }
            }
        }
        for (id, t, target, onset, at) in fired {
            let mut f = Finding::new();
            f.add(
                cf::NOT_PROVIDED,
                Severity::Hold,
                format!(
                    "{} held since {} s; no {} on {target} within {} s",
                    t.name,
                    onset / SEC,
                    t.expect.action,
                    t.expect.within_s
                ),
            );
            let call = Call {
                at_ns: at + (t.expect.within_s * 1e9) as i64,
                controller: id,
                action: t.expect.action.clone(),
                target,
                ..Call::default()
            };
            let v = self.decide(&call, VerdictSource::Timer, f, None);
            self.pending.push(v);
        }
    }
}
