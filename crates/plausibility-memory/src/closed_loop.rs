//! The Rust hot path and the cold path wired in-process (ADR 8).
//!
//! Output records are copied into a bounded ring of micro-batches (oldest
//! batch dropped and counted when full). At each batch boundary in stream
//! time the cold path consumes the ring and may publish a threshold table,
//! which is swapped into the filter before the next input record.

use crate::cold::{ColdConfig, ColdPath};
use plausibility_corpus::latency::{LatencyHist, LatencyWindow, WINDOW_NS, clock_resolution_ns};
use plausibility_corpus::{InputRecord, OutputRecord, TruthRecord};
use plausibility_difftest::{Runner, conv};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct LoopOptions {
    pub cold: ColdConfig,
    /// Stop the cold path at this stream time (fail-open test).
    pub cold_down_at_ns: Option<i64>,
    /// Ring capacity in batches.
    pub ring_batches: usize,
}

impl Default for LoopOptions {
    fn default() -> Self {
        LoopOptions {
            cold: ColdConfig::default(),
            cold_down_at_ns: None,
            ring_batches: 64,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LoopStats {
    pub input_records: u64,
    pub samples: u64,
    pub output_records: u64,
    pub tables_published: u64,
    pub batches_dropped: u64,
    pub cold_wall_s: f64,
    pub hot_wall_s: f64,
}

pub struct ClosedLoop {
    pub cold: ColdPath,
    runner: Runner,
    opts: LoopOptions,
    ring: VecDeque<Vec<OutputRecord>>,
    current: Vec<OutputRecord>,
    next_boundary: Option<i64>,
    now: i64,
    started: bool,
    pub stats: LoopStats,
    /// Hot-path `observe()` timings, one window per `WINDOW_NS` of stream
    /// time (written as `latency.jsonl`).
    pub latency: Vec<LatencyWindow>,
    /// The whole run's timings.
    pub latency_total: LatencyHist,
    lat_cur: LatencyHist,
    lat_cur_t: i64,
}

/// Sink for what the loop produces.
pub trait LoopSink {
    /// A hot-path output record.
    fn output(&mut self, r: &OutputRecord);
    /// A record of the replayable input (the original input with the cold
    /// path's tables in place of the host's).
    fn input(&mut self, r: &InputRecord);
}

impl LoopSink for (Vec<OutputRecord>, Vec<InputRecord>) {
    fn output(&mut self, r: &OutputRecord) {
        self.0.push(r.clone());
    }
    fn input(&mut self, r: &InputRecord) {
        self.1.push(r.clone());
    }
}

impl ClosedLoop {
    pub fn new(truth: &[TruthRecord], capacity: usize, opts: LoopOptions) -> Self {
        let mut runner = Runner::new(capacity);
        runner.timing = true;
        let res = clock_resolution_ns();
        let hist = LatencyHist {
            res_ns: res,
            ..LatencyHist::default()
        };
        ClosedLoop {
            cold: ColdPath::new(opts.cold.clone(), truth),
            runner,
            opts,
            ring: VecDeque::new(),
            current: Vec::new(),
            next_boundary: None,
            now: i64::MIN,
            started: false,
            stats: LoopStats::default(),
            latency: Vec::new(),
            latency_total: hist.clone(),
            lat_cur: hist,
            lat_cur_t: i64::MIN,
        }
    }

    fn cold_up(&self, t: i64) -> bool {
        self.opts.cold_down_at_ns.is_none_or(|d| t < d)
    }

    fn hot(&mut self, r: &InputRecord, sink: &mut impl LoopSink) -> Result<(), String> {
        let t0 = std::time::Instant::now();
        self.runner.step(r)?;
        for rec in self.runner.out.drain(..) {
            let o = conv(&rec);
            sink.output(&o);
            self.current.push(o);
            self.stats.output_records += 1;
        }
        self.stats.hot_wall_s += t0.elapsed().as_secs_f64();
        Ok(())
    }

    fn boundary(&mut self, b: i64, sink: &mut impl LoopSink) -> Result<(), String> {
        // Close the current micro-batch into the ring.
        self.ring.push_back(std::mem::take(&mut self.current));
        while self.ring.len() > self.opts.ring_batches {
            self.ring.pop_front();
            self.stats.batches_dropped += 1;
        }
        if !self.cold_up(b) {
            // The cold path is down: nothing consumes the ring, nothing is
            // published. The ring keeps only the newest batches.
            return Ok(());
        }
        let t0 = std::time::Instant::now();
        let records: Vec<OutputRecord> = self.ring.drain(..).flatten().collect();
        let table = self.cold.batch(&records, b);
        self.stats.cold_wall_s += t0.elapsed().as_secs_f64();
        if let Some(t) = table {
            let rec = InputRecord::Config(t);
            sink.input(&rec);
            self.hot(&rec, sink)?;
            self.stats.tables_published += 1;
        }
        Ok(())
    }

    /// Feed one input record.
    pub fn step(&mut self, r: &InputRecord, sink: &mut impl LoopSink) -> Result<(), String> {
        self.stats.input_records += 1;
        let t = match r {
            InputRecord::Sample(s) => Some(s.arrival_ns),
            InputRecord::Tick { now_ns } => Some(*now_ns),
            _ => None,
        };
        if let Some(t) = t {
            self.now = self.now.max(t);
            let batch = self.opts.cold.batch_ns;
            let nb = *self
                .next_boundary
                .get_or_insert_with(|| (t.div_euclid(batch) + 1) * batch);
            let mut b = nb;
            while self.now >= b {
                self.boundary(b, sink)?;
                b += batch;
            }
            self.next_boundary = Some(b);
        }
        match r {
            InputRecord::Config(table) => {
                let merged = self.cold.set_base(table);
                if !self.started {
                    self.started = true;
                    let rec = InputRecord::Config(merged);
                    sink.input(&rec);
                    self.hot(&rec, sink)?;
                }
                // Later host tables are merged and republished by the cold
                // path at the next boundary.
            }
            InputRecord::Sample(s) => {
                self.stats.samples += 1;
                self.cold.note_class(s.series.0, s.class);
                sink.input(r);
                self.hot(r, sink)?;
                self.time_sample(s.arrival_ns);
            }
            InputRecord::Retire { series } => {
                self.cold.retire_at(series.0, self.now);
                sink.input(r);
                self.hot(r, sink)?;
            }
            _ => {
                sink.input(r);
                self.hot(r, sink)?;
            }
        }
        Ok(())
    }

    fn time_sample(&mut self, t: i64) {
        let ns = self.runner.last_observe_ns;
        let w = t.div_euclid(WINDOW_NS) * WINDOW_NS;
        if w != self.lat_cur_t {
            self.close_latency_window();
            self.lat_cur_t = w;
        }
        self.lat_cur.add(ns);
        self.latency_total.add(ns);
    }

    fn close_latency_window(&mut self) {
        if self.lat_cur.count > 0 {
            self.latency.push(self.lat_cur.window(self.lat_cur_t));
        }
        self.lat_cur = LatencyHist {
            res_ns: self.lat_cur.res_ns,
            ..LatencyHist::default()
        };
    }

    /// The hot-path filter (after the first table).
    pub fn filter(&self) -> Option<&plausibility_core::Filter> {
        self.runner.filter()
    }

    /// Start of the next micro-batch, once time has started.
    pub fn next_boundary(&self) -> Option<i64> {
        self.next_boundary
    }

    /// Stream time reached so far.
    pub fn now(&self) -> i64 {
        self.now
    }

    /// Finish the run (after the input's `flush`).
    pub fn finish(&mut self) {
        let now = self.now;
        if self.cold_up(now) {
            // The flush's records: judged, but no table follows the stream.
            let records: Vec<OutputRecord> = self
                .ring
                .drain(..)
                .flatten()
                .chain(self.current.drain(..))
                .collect();
            let _ = self.cold.batch(&records, now);
        }
        self.cold.finish(now);
        self.close_latency_window();
    }
}

/// Run a whole stream in memory.
pub fn run(
    input: &[InputRecord],
    truth: &[TruthRecord],
    opts: LoopOptions,
) -> Result<(Vec<OutputRecord>, Vec<InputRecord>, ClosedLoop), String> {
    let cap = plausibility_difftest::capacity_for(input);
    let mut lp = ClosedLoop::new(truth, cap, opts);
    let mut sink = (Vec::new(), Vec::new());
    for r in input {
        lp.step(r, &mut sink)?;
    }
    lp.finish();
    Ok((sink.0, sink.1, lp))
}
