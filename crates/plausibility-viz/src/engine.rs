//! Streaming engine: advances a run to a simulated time and produces the
//! batch of events (input samples, records, rung changes, truth) up to it.
//!
//! Two verdict sources behind one interface: computed in-process by
//! `plausibility-core` (live mode, latency measured per `observe`), or read
//! from a recorded output interleaved by its emission clock (replay).

use crate::convert;
use crate::protocol::{Batch, F, Health, InTuple, Latency, RecTuple, RungTuple, SeriesMeta};
use crate::run::{Run, unknown_series};
use plausibility_core as pc;
use plausibility_corpus::InputRecord;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

const LAT_BUCKETS: usize = 40;
const NO_RUNG: u8 = u8::MAX;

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
    // Health counters.
    samples_in: u64,
    records_out: u64,
    by_action: [u64; 6],
    by_kind: [u64; 4],
    suppressed: u64,
    lat: [u64; LAT_BUCKETS],
    lat_count: u64,
    lat_max: u64,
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
            samples_in: 0,
            records_out: 0,
            by_action: [0; 6],
            by_kind: [0; 4],
            suppressed: 0,
            lat: [0; LAT_BUCKETS],
            lat_count: 0,
            lat_max: 0,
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
            && r.data.output.as_ref().is_none_or(|o| self.out_cursor >= o.len())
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
                    let i = self.idx(s.series.0, b);
                    b.s.push(InTuple(i, s.event_ns, s.arrival_ns, F(s.value)));
                    self.samples_in += 1;
                    if let Some(f) = self.filter.as_mut() {
                        let cs = convert::sample(s);
                        let t0 = Instant::now();
                        f.observe(&cs, &mut self.scratch);
                        let ns = t0.elapsed().as_nanos() as u64;
                        let bucket = (63 - ns.max(1).leading_zeros()) as usize;
                        self.lat[bucket.min(LAT_BUCKETS - 1)] += 1;
                        self.lat_count += 1;
                        self.lat_max = self.lat_max.max(ns);
                        self.drain_scratch(b);
                    }
                }
                InputRecord::Tick { now_ns } => {
                    if *now_ns > t {
                        break;
                    }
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
    }

    /// Run to the end in one call (tests and export).
    pub fn advance_all(&mut self, b: &mut Batch) {
        self.advance(i64::MAX, b);
    }

    fn percentile(&self, q: f64) -> u64 {
        if self.lat_count == 0 {
            return 0;
        }
        let target = ((self.lat_count as f64) * q).ceil().max(1.0) as u64;
        let mut acc = 0;
        for (i, &c) in self.lat.iter().enumerate() {
            acc += c;
            if acc >= target {
                // Geometric midpoint of [2^i, 2^(i+1)).
                return ((1u64 << i) as f64 * std::f64::consts::SQRT_2) as u64;
            }
        }
        self.lat_max
    }

    pub fn health(&self, sim_rate: f64) -> Health {
        let latency = self.run.computed().then(|| Latency {
            buckets: self.lat.to_vec(),
            count: self.lat_count,
            p50_ns: self.percentile(0.5),
            p99_ns: self.percentile(0.99),
            max_ns: self.lat_max,
            note: "per observe() call, wall clock, log2 buckets; includes timer overhead".into(),
        });
        let stats = self.filter.as_ref().map(|f| f.stats());
        Health {
            t: self.clock,
            samples_in: self.samples_in,
            records_out: self.records_out,
            series: stats.map(|s| s.series_count as u64).unwrap_or((self.run.meta.series.len() + self.extra_meta.len()) as u64),
            by_action: self.by_action,
            by_kind: self.by_kind,
            suppressed: self.suppressed,
            latency,
            cold_lag_ms: None,
            overflow_series: stats.map(|s| s.overflow_series).unwrap_or(0),
            sim_rate,
        }
    }
}
