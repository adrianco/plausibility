//! Conversion between the corpus JSON types (`plausibility-corpus`) and the
//! core (`plausibility-core`), and a stream runner shared by `difftest` and
//! `plausibility-run`.

use cp::encoding::SeriesId;
use cp::input::{InputRecord, InputSample, MetricKind};
use cp::output::{Action as CA, OutputRecord, Rung as CR, Sketch as CS, Verdict as CV};
use plausibility_core as pc;
use plausibility_corpus as cp;

pub fn kind(k: MetricKind) -> pc::Kind {
    match k {
        MetricKind::Gauge => pc::Kind::Gauge,
        MetricKind::Counter => pc::Kind::Counter,
        MetricKind::Delta => pc::Kind::Delta,
    }
}

pub fn cfg(c: &cp::input::SeriesConfig) -> pc::SeriesConfig {
    pc::SeriesConfig {
        kind: kind(c.kind),
        min: c.min,
        max: c.max,
        max_step: c.max_step,
        expected_interval_ns: c.expected_interval_ns,
        stale_factor: c.stale_factor,
        infrequent_factor: c.infrequent_factor,
        lag_floor_ns: c.lag_floor_ns,
        lag_factor: c.lag_factor,
        future_tolerance_ns: c.future_tolerance_ns,
        budget: c.budget,
        window_ns: c.window_ns,
        sample_keep: c.sample_keep,
        warmup: c.warmup,
    }
}

/// Core table from a `config` line: per-series entries (with cold flags) and
/// class entries, each resolved over the default, and template clusters.
pub fn table(t: &cp::input::ThresholdTable) -> Result<pc::ThresholdTable, pc::ConfigError> {
    let mut b = pc::ThresholdTable::builder(t.threshold_version)
        .max_series(t.max_series as usize)
        .global_budget(t.global_budget)
        .cold_enabled(t.cold_enabled)
        .default_config(cfg(&t.default));
    for (id, o) in &t.series {
        b = b.series_entry(
            id.0,
            pc::SeriesEntry {
                config: cfg(&t.default.with(o)),
                cold_flags: o.cold_flags.unwrap_or(0),
                cold_valid_until_ns: o.cold_valid_until_ns.unwrap_or(i64::MIN),
            },
        );
    }
    for (c, o) in &t.classes {
        b = b.class(c.0, cfg(&t.default.with(o)));
    }
    // Template clusters (hot-path.md section 2.2b, revision 7).
    for (id, c) in &t.clusters {
        b = b.cluster(id.0, *c);
    }
    b.build()
}

pub fn sample(s: &InputSample) -> pc::Sample {
    pc::Sample {
        series: s.series.0,
        event_ns: s.event_ns,
        arrival_ns: s.arrival_ns,
        seq: s.seq,
        value: s.value,
        start_ns: s.start_ns,
        class: s.class,
    }
}

pub fn verdict(v: &pc::Verdict) -> CV {
    CV {
        confidence: v.confidence,
        action: match v.action {
            pc::Action::Pass => CA::Pass,
            pc::Action::Annotate => CA::Annotate,
            pc::Action::Dedup => CA::Dedup,
            pc::Action::Summarise => CA::Summarise,
            pc::Action::Sample => CA::Sample,
            pc::Action::Missing => CA::Missing,
        },
        flags: v.flags,
        suppressed: v.suppressed,
        lag_ms: v.lag_ms,
        format_version: v.format_version,
        rung: match v.rung {
            pc::Rung::Pass => CR::Pass,
            pc::Rung::Dedup => CR::Dedup,
            pc::Rung::Summarise => CR::Summarise,
            pc::Rung::Sample => CR::Sample,
        },
        threshold_version: v.threshold_version,
    }
}

pub fn conv(r: &pc::Record) -> OutputRecord {
    match r {
        pc::Record::Sample {
            sample: s,
            verdict: vd,
        } => OutputRecord::Sample {
            series: SeriesId(s.series),
            event_ns: s.event_ns,
            arrival_ns: s.arrival_ns,
            seq: s.seq,
            value: s.value,
            verdict: verdict(vd),
        },
        pc::Record::Run(r) => OutputRecord::Run {
            series: SeriesId(r.series),
            value: r.value,
            count: r.count,
            first_ns: r.first_ns,
            last_ns: r.last_ns,
            verdict: verdict(&r.verdict),
        },
        pc::Record::Summary(s) => OutputRecord::Summary {
            series: SeriesId(s.series),
            count: s.count,
            sum: s.sum,
            min: s.min,
            max: s.max,
            last: s.last,
            first_ns: s.first_ns,
            last_ns: s.last_ns,
            sketch: CS {
                zero: s.sketch.zero,
                negative: s.sketch.negative,
                nonfinite: s.sketch.nonfinite,
                bins: s.sketch.bins().collect(),
            },
            verdict: verdict(&s.verdict),
        },
        pc::Record::Missing(m) => OutputRecord::Missing {
            series: SeriesId(m.series),
            deadline_ns: m.deadline_ns,
            verdict: verdict(&m.verdict),
        },
    }
}

/// Drives a core filter from input records. The series capacity is fixed at
/// construction (the first `config` line builds the filter), so callers pass
/// the largest `max_series` they will see (hot-path.md 2.3, capacity).
pub struct Runner {
    capacity: usize,
    filter: Option<pc::Filter>,
    /// Records emitted since the last `take`.
    pub out: Vec<pc::Record>,
    pub samples: u64,
    /// Time each sample's `observe()` call (wall clock) into `last_observe_ns`.
    pub timing: bool,
    /// Duration of the latest timed `observe()` call, in ns.
    pub last_observe_ns: u64,
}

impl Runner {
    pub fn new(capacity: usize) -> Self {
        Runner {
            capacity,
            filter: None,
            out: Vec::new(),
            samples: 0,
            timing: false,
            last_observe_ns: 0,
        }
    }

    pub fn filter(&self) -> Option<&pc::Filter> {
        self.filter.as_ref()
    }

    /// Apply one input record. Errors only for an invalid initial table or
    /// an event before the first table; a later invalid table is rejected
    /// (counted by the filter) as the spec requires.
    pub fn step(&mut self, r: &InputRecord) -> Result<(), String> {
        match r {
            InputRecord::Config(t) => match (table(t), self.filter.as_mut()) {
                (Ok(t), None) => {
                    let cap = self.capacity.max(t.max_series().min(1 << 22));
                    self.filter = Some(pc::Filter::with_capacity(pc::Arc::new(t), cap));
                }
                (Ok(t), Some(f)) => {
                    let _ = f.publish(pc::Arc::new(t));
                }
                (Err(e), None) => return Err(format!("invalid initial table: {e:?}")),
                (Err(_), Some(_)) => {}
            },
            InputRecord::Sample(s) => {
                self.samples += 1;
                let f = self.filter.as_mut().ok_or("sample before config")?;
                let cs = sample(s);
                if self.timing {
                    let t0 = std::time::Instant::now();
                    f.observe(&cs, &mut self.out);
                    self.last_observe_ns = t0.elapsed().as_nanos() as u64;
                } else {
                    f.observe(&cs, &mut self.out)
                }
            }
            InputRecord::Tick { now_ns } => {
                let n = *now_ns;
                let f = self.filter.as_mut().ok_or("tick before config")?;
                f.tick(n, &mut self.out)
            }
            InputRecord::Retire { series } => {
                let id = series.0;
                let f = self.filter.as_mut().ok_or("retire before config")?;
                f.retire(id, &mut self.out)
            }
            InputRecord::Flush => {
                let f = self.filter.as_mut().ok_or("flush before config")?;
                f.flush(&mut self.out)
            }
        }
        Ok(())
    }
}

/// Largest `max_series` over the stream's tables (the capacity to build with).
pub fn capacity_for(input: &[InputRecord]) -> usize {
    input
        .iter()
        .filter_map(|r| {
            if let InputRecord::Config(t) = r {
                Some(t.max_series as usize)
            } else {
                None
            }
        })
        .max()
        .unwrap_or(1)
}

/// Run a whole stream and convert the output.
pub fn run(input: &[InputRecord]) -> Vec<OutputRecord> {
    let mut r = Runner::new(capacity_for(input));
    for rec in input {
        r.step(rec).expect("valid stream");
    }
    r.out.iter().map(conv).collect()
}
