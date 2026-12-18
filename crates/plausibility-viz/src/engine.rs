//! Streaming engine: advances a run to a simulated time and produces the
//! batch of events (input samples, records, rung changes, truth) up to it.
//!
//! Two verdict sources behind one interface: computed in-process by
//! `plausibility-core` (live mode, latency measured per `observe`), or read
//! from a recorded output interleaved by its emission clock (replay).

use crate::convert;
use crate::protocol::{
    Batch, CanaryEvent, ColdHealth, ColdTuple, F, Health, InTuple, Latency, RecTuple, RungTuple,
    SeriesMeta,
};
use crate::run::{Run, unknown_series};
use plausibility_core as pc;
use plausibility_corpus::InputRecord;
use plausibility_corpus::latency::{LatencyHist, clock_resolution_ns};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const LAT_BUCKETS: usize = 40;
const NO_RUNG: u8 = u8::MAX;
/// `UNCHECKED` flag bit (hot-path.md section 8).
const UNCHECKED: u16 = 1 << 10;

/// Cold-path state seen from the published tables in the input stream.
#[derive(Default)]
struct ColdState {
    /// Cold flags in force per series index (absent = 0).
    flags: HashMap<u32, u16>,
    tables: u64,
    last_table_ns: Option<i64>,
    valid_until_ns: Option<i64>,
    down_since_ns: Option<i64>,
    unchecked_records: u64,
    canary_failures: u64,
}

pub struct Engine {
    run: Arc<Run>,
    /// Series seen in the stream but not declared in the truth.
    extra: HashMap<u64, u32>,
    extra_meta: Vec<SeriesMeta>,
    t_cursor: usize,
    in_cursor: usize,
    out_cursor: usize,
    filter: Option<pc::Filter>,
    scratch: Vec<pc::Record>,
    last_rung: Vec<u8>,
    clock: i64,
    /// Time of the latest input sample or tick processed.
    in_clock: i64,
    ctl_cursor: usize,
    model_cursor: usize,
    canary_cursor: usize,
    cold: ColdState,
    // Health counters.
    samples_in: u64,
    records_out: u64,
    by_action: [u64; 6],
    by_kind: [u64; 4],
    suppressed: u64,
    /// Live `observe()` timings.
    lat: LatencyHist,
}

impl Engine {
    pub fn new(run: Arc<Run>) -> Engine {
        let n = run.meta.series.len();
        Engine {
            run,
            extra: HashMap::new(),
            extra_meta: Vec::new(),
            t_cursor: 0,
            in_cursor: 0,
            out_cursor: 0,
            filter: None,
            scratch: Vec::with_capacity(64),
            last_rung: vec![NO_RUNG; n],
            clock: i64::MIN,
            in_clock: 0,
            ctl_cursor: 0,
            model_cursor: 0,
            canary_cursor: 0,
            cold: ColdState::default(),
            samples_in: 0,
            records_out: 0,
            by_action: [0; 6],
            by_kind: [0; 4],
            suppressed: 0,
            lat: LatencyHist {
                res_ns: clock_resolution_ns(),
                ..LatencyHist::default()
            },
        }
    }

    pub fn run(&self) -> &Arc<Run> {
        &self.run
    }

    /// Back to the start of the run (used by seek).
    pub fn reset(&mut self) {
        *self = Engine::new(self.run.clone());
    }

    pub fn clock(&self) -> i64 {
        self.clock
    }

    pub fn start_ns(&self) -> i64 {
        0
    }

    pub fn is_done(&self) -> bool {
        let r = &self.run;
        self.t_cursor >= r.truth_events.len()
            && self.in_cursor >= r.data.input.len()
            && r.data
                .output
                .as_ref()
                .is_none_or(|o| self.out_cursor >= o.len())
            && self.ctl_cursor >= r.data.layers.control.len()
            && self.model_cursor >= r.data.layers.model.len()
            && self.canary_cursor >= r.data.layers.canaries.len()
    }

    fn idx(&mut self, id: u64, b: &mut Batch) -> u32 {
        if let Some(&i) = self.run.index.get(&id) {
            return i;
        }
        if let Some(&i) = self.extra.get(&id) {
            return i;
        }
        let i = (self.run.meta.series.len() + self.extra_meta.len()) as u32;
        self.extra.insert(id, i);
        let m = unknown_series(i, id);
        self.extra_meta.push(m.clone());
        self.last_rung.push(NO_RUNG);
        b.ns.push(m);
        i
    }

    fn push_record(&mut self, t: RecTuple, b: &mut Batch) {
        self.records_out += 1;
        self.by_action[(t.action() as usize).min(5)] += 1;
        self.by_kind[(t.kind() as usize).min(3)] += 1;
        self.suppressed += t.suppressed() as u64;
        if t.7 & UNCHECKED != 0 {
            self.cold.unchecked_records += 1;
        }
        let s = t.series() as usize;
        if let Some(lr) = self.last_rung.get_mut(s)
            && *lr != t.rung()
        {
            *lr = t.rung();
            b.g.push(RungTuple(t.series(), t.t1(), t.rung()));
        }
        b.r.push(t);
    }

    fn drain_scratch(&mut self, b: &mut Batch) {
        let recs = std::mem::take(&mut self.scratch);
        for r in &recs {
            let i = self.idx(r.series(), b);
            self.push_record(convert::core_record(i, r), b);
        }
        self.scratch = recs;
        self.scratch.clear();
    }

    /// Advance to simulated time `t`, appending events to `b`.
    pub fn advance(&mut self, t: i64, b: &mut Batch) {
        let run = self.run.clone();
        let clock = t.min(run.end_ns);
        if clock > self.clock {
            self.clock = clock;
        }
        b.t = self.clock;
        while let Some(ev) = run.truth_events.get(self.t_cursor) {
            if ev.time() > t {
                break;
            }
            b.tr.push(ev.clone());
            self.t_cursor += 1;
        }
        let computed = run.computed();
        while let Some(rec) = run.data.input.get(self.in_cursor) {
            match rec {
                InputRecord::Config(tab) => {
                    if tab.cold_enabled {
                        self.cold_table(tab, b);
                    }
                    if computed {
                        match convert::table(tab) {
                            Ok(tab) => {
                                let tab = pc::Arc::new(tab);
                                match self.filter.as_mut() {
                                    None => self.filter = Some(pc::Filter::new(tab)),
                                    Some(f) => {
                                        let _ = f.publish(tab);
                                    }
                                }
                            }
                            Err(_) => { /* invalid table: rejected, keep the one in force */ }
                        }
                    }
                }
                InputRecord::Sample(s) => {
                    if s.arrival_ns > t {
                        break;
                    }
                    self.in_clock = self.in_clock.max(s.arrival_ns);
                    let i = self.idx(s.series.0, b);
                    b.s.push(InTuple(i, s.event_ns, s.arrival_ns, F(s.value)));
                    self.samples_in += 1;
                    if let Some(f) = self.filter.as_mut() {
                        let cs = convert::sample(s);
                        let t0 = Instant::now();
                        f.observe(&cs, &mut self.scratch);
                        self.lat.add(t0.elapsed().as_nanos() as u64);
                        self.drain_scratch(b);
                    }
                }
                InputRecord::Tick { now_ns } => {
                    if *now_ns > t {
                        break;
                    }
                    self.in_clock = self.in_clock.max(*now_ns);
                    if let Some(f) = self.filter.as_mut() {
                        f.tick(*now_ns, &mut self.scratch);
                        self.drain_scratch(b);
                    }
                }
                InputRecord::Retire { series } => {
                    if let Some(f) = self.filter.as_mut() {
                        f.retire(series.0, &mut self.scratch);
                        self.drain_scratch(b);
                    }
                }
                InputRecord::Flush => {
                    if let Some(f) = self.filter.as_mut() {
                        f.flush(&mut self.scratch);
                        self.drain_scratch(b);
                    }
                }
            }
            self.in_cursor += 1;
        }
        if let Some(out) = &run.data.output {
            while let Some(r) = out.get(self.out_cursor) {
                if run.out_clock[self.out_cursor] > t {
                    break;
                }
                let i = self.idx(r.series().0, b);
                self.push_record(convert::output_record(i, r), b);
                self.out_cursor += 1;
            }
        }
        self.advance_layers(t, b);
    }

    /// Layers recorded beside the output: control verdicts, model records and
    /// canary failures up to `t`, and the cold path's up/down state.
    fn advance_layers(&mut self, t: i64, b: &mut Batch) {
        let run = self.run.clone();
        let l = &run.data.layers;
        while let Some(v) = l.control.get(self.ctl_cursor) {
            if v.at_ns > t {
                break;
            }
            b.cv.push(v.clone());
            self.ctl_cursor += 1;
        }
        while let Some(v) = l.model.get(self.model_cursor) {
            if v.at_ns > t {
                break;
            }
            b.mv.push(v.clone());
            self.model_cursor += 1;
        }
        while let Some(c) = l.canaries.get(self.canary_cursor) {
            if c.at_ns > t {
                break;
            }
            let s = self.idx(c.series, b);
            b.cn.push(CanaryEvent {
                s,
                at_ns: c.at_ns,
                failure: c.failure.clone(),
                path: c.path.clone(),
            });
            self.cold.canary_failures += 1;
            self.canary_cursor += 1;
        }
        if let Some(v) = self.cold.valid_until_ns
            && self.clock >= v
            && self.cold.down_since_ns.is_none()
        {
            self.cold.down_since_ns = Some(v);
        }
    }

    /// A published table with the cold path enabled: emit the series whose
    /// cold flags changed, at the time of the latest input before it.
    fn cold_table(&mut self, tab: &plausibility_corpus::ThresholdTable, b: &mut Batch) {
        let at = self.in_clock;
        let mut seen = std::collections::HashSet::new();
        let mut valid = None::<i64>;
        for (id, o) in &tab.series {
            let i = self.idx(id.0, b);
            seen.insert(i);
            let f = o.cold_flags.unwrap_or(0);
            if let Some(v) = o.cold_valid_until_ns {
                valid = Some(valid.map_or(v, |x| x.max(v)));
            }
            let old = self.cold.flags.get(&i).copied().unwrap_or(0);
            if f != old {
                b.c.push(ColdTuple(i, at, f));
                if f == 0 {
                    self.cold.flags.remove(&i);
                } else {
                    self.cold.flags.insert(i, f);
                }
            }
        }
        let gone: Vec<u32> = self
            .cold
            .flags
            .keys()
            .filter(|i| !seen.contains(i))
            .copied()
            .collect();
        for i in gone {
            self.cold.flags.remove(&i);
            b.c.push(ColdTuple(i, at, 0));
        }
        self.cold.tables += 1;
        self.cold.last_table_ns = Some(at);
        if valid.is_some() {
            self.cold.valid_until_ns = valid;
            if valid.is_some_and(|v| v > at) {
                self.cold.down_since_ns = None;
            }
        }
    }

    /// Run to the end in one call (tests and export).
    pub fn advance_all(&mut self, b: &mut Batch) {
        self.advance(i64::MAX, b);
    }

    /// Overhead summary: live timings, or the recorded windows up to the clock.
    fn latency(&self) -> Option<Latency> {
        let (h, origin, note) = if self.run.computed() {
            (
                self.lat.clone(),
                "live",
                "measured here per observe() call, wall clock, includes timer overhead",
            )
        } else if !self.run.data.latency.is_empty() {
            let mut h = LatencyHist::default();
            for w in self
                .run
                .data
                .latency
                .iter()
                .take_while(|w| w.t_ns <= self.clock)
            {
                h.merge(w);
            }
            (
                h,
                "recorded",
                "measured per observe() call while this run's verdicts were computed (plausibility-cold run, release build), wall clock, includes timer overhead",
            )
        } else {
            return None;
        };
        Some(Latency {
            buckets: h.octaves(LAT_BUCKETS),
            count: h.count,
            min_ns: h.min_ns,
            mean_ns: h.mean_ns(),
            p50_ns: h.quantile_ns(0.5).round() as u64,
            p99_ns: h.quantile_ns(0.99).round() as u64,
            p999_ns: h.quantile_ns(0.999).round() as u64,
            max_ns: h.max_ns,
            res_ns: h.res_ns,
            origin: origin.into(),
            note: note.into(),
        })
    }

    pub fn health(&self, sim_rate: f64) -> Health {
        let latency = self.latency();
        let stats = self.filter.as_ref().map(|f| f.stats());
        Health {
            t: self.clock,
            samples_in: self.samples_in,
            records_out: self.records_out,
            series: stats
                .map(|s| s.series_count as u64)
                .unwrap_or((self.run.meta.series.len() + self.extra_meta.len()) as u64),
            by_action: self.by_action,
            by_kind: self.by_kind,
            suppressed: self.suppressed,
            latency,
            cold_lag_ms: self
                .run
                .layers
                .cold
                .then(|| {
                    self.cold
                        .last_table_ns
                        .map(|l| (self.clock - l).max(0) as u64 / 1_000_000)
                })
                .flatten(),
            cold: self.run.layers.cold.then(|| ColdHealth {
                up: self.cold.valid_until_ns.is_some_and(|v| self.clock < v),
                tables: self.cold.tables,
                last_table_ns: self.cold.last_table_ns,
                valid_until_ns: self.cold.valid_until_ns,
                down_since_ns: self.cold.down_since_ns,
                flagged_series: self.cold.flags.len() as u64,
                unchecked_records: self.cold.unchecked_records,
                canary_failures: self.cold.canary_failures,
            }),
            overflow_series: stats.map(|s| s.overflow_series).unwrap_or(0),
            sim_rate,
        }
    }
}
