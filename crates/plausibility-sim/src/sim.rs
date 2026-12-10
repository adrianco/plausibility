//! The simulation run: event loop, emission, hazard injection, observability
//! path and controllers. Writes `input.jsonl` and `truth.jsonl`.

use crate::catalog::{self, COMPONENTS, LOG_TEMPLATES, MS, SEC, SeriesDef, Source, ZONES};
use crate::detmath;
use crate::engine::EventQueue;
use crate::model::Model;
use crate::rng::Rng;
use crate::scenario::{Params, Scenario, glob, secs};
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
}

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
    input: JsonlWriter<WI>,
    truth: JsonlWriter<WT>,
    end_ns: i64,
    stats: RunStats,
    agent_sent: [u64; 3],
    derived: Vec<(usize, i64, i64)>,
    next_inj_id: u64,
}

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
    let mut sim = Sim::new(sc, seed, input, truth)?;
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
        let series = catalog::catalog();
        let rt = series
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mut rng = Rng::derive(seed, "series", i as u64);
                let phase = rng.below(s.interval_ns as u64) as i64;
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
                }
            })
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
        };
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
                _ => {
                    // wrong_bottleneck: `component` is the real bottleneck.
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
                        json!({"stpa": "model.mismatch", "controller": "ai_sre", "assumed": an, "actual": cn}),
                    );
                }
            }
        }
        self.scripted.sort_by_key(|a| a.at);

        // Header lines.
        self.input
            .write(&InputRecord::Config(catalog::threshold_table(&self.series)))?;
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
        for (from, to, rel) in catalog::edges() {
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
        Ok(())
    }

    fn run(&mut self) -> io::Result<()> {
        while let Some((t, ev)) = self.q.pop() {
            match ev {
                Ev::Deliver(p) => self.deliver(p)?,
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
                Ev::Scripted(i) => {
                    let a = self.scripted[i as usize].clone();
                    if let Some((z, c, d)) = a.scale {
                        let comp = &mut self.model.zones[z].comps[c];
                        comp.instances =
                            (i64::from(comp.instances) + i64::from(d)).clamp(1, 1000) as u32;
                        comp.cooldown_until_ns = t + 120 * SEC;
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
        // Close derived too-rapid intervals and record them.
        for s in 0..self.rt.len() {
            if let Some((a, b)) = self.rt[s].flag_open.take() {
                self.derived.push((s, a, b));
            }
        }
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

    fn step(&mut self, t: i64) -> io::Result<()> {
        // Apply faults active during [t, t+1s).
        for zone in &mut self.model.zones {
            zone.load_factor = 1.0;
            for c in &mut zone.comps {
                c.down = false;
                c.cap_factor = 1.0;
                c.latency_factor = 1.0;
            }
        }
        for f in &self.faults {
            if t < f.start || t >= f.end {
                continue;
            }
            let zone = &mut self.model.zones[f.zone];
            match f.kind.as_str() {
                "load_surge" => zone.load_factor *= f.factor,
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
        self.model.step(t);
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
    fn read_value(&mut self, s: usize) -> f64 {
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
        let v = self.read_value(s);
        self.emit(s, t, v)?;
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
        let grid = phase + ((t - phase).div_euclid(e) + 1) * e;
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
            }),
        );
        Ok(())
    }

    fn deliver(&mut self, p: Pending) -> io::Result<()> {
        let s = p.s as usize;
        self.input.write(&InputRecord::Sample(InputSample {
            series: self.series[s].id,
            event_ns: p.event_ns,
            arrival_ns: p.arrival_ns,
            seq: p.seq,
            value: p.value,
        }))?;
        self.stats.samples += 1;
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
                let comp = &mut self.model.zones[z].comps[c];
                if comp.down || t < comp.cooldown_until_ns {
                    continue;
                }
                let u = comp.util;
                let inst = comp.instances;
                let (action, delta) = if u > 0.65 {
                    (
                        "scale_out",
                        ((f64::from(inst) * (u / 0.5 - 1.0)).ceil() as i32).clamp(1, 20),
                    )
                } else if u < 0.2 && inst > 2 {
                    ("scale_in", -1)
                } else {
                    continue;
                };
                comp.instances = (i64::from(inst) + i64::from(delta)).clamp(1, 1000) as u32;
                comp.cooldown_until_ns = t + 60 * SEC;
                let params = json!({"by": delta.abs(), "from": inst, "utilization": detmath::round_to(u, 100.0)});
                self.action("autoscaler", action, format!("{cname}.{zname}"), t, params)?;
            }
        }
        Ok(())
    }

    fn ai_sre(&mut self, t: i64) -> io::Result<()> {
        for (z, zname) in ZONES.iter().enumerate() {
            let r = self.model.take_error_ratio(z);
            let zone = &mut self.model.zones[z];
            if zone.shifted {
                continue;
            }
            if r > 0.25 {
                zone.strikes += 1;
            } else {
                zone.strikes = 0;
            }
            if zone.strikes >= self.sc.ai_sre_strikes {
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
            if !self.model.zones[z].shifted {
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
}
