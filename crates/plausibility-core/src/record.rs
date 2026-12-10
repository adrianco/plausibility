//! Output records (hot-path.md section 4) and the sink they are written to.

use alloc::vec::Vec;

use crate::sketch::Sketch;
use crate::types::{Sample, Verdict};

/// A deduplicated run (section 7.3, dedup rung) or the held-suppressed run
/// emitted by `flush` (section 7.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunRecord {
    pub series: u64,
    pub value: f64,
    /// Number of samples the record stands for.
    pub count: u64,
    pub first_ns: i64,
    pub last_ns: i64,
    pub verdict: Verdict,
}

/// A summarise-window summary (section 7.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SummaryRecord {
    pub series: u64,
    pub count: u64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub last: f64,
    pub first_ns: i64,
    pub last_ns: i64,
    pub sketch: Sketch,
    pub verdict: Verdict,
}

/// A missed deadline (section 6.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MissingRecord {
    pub series: u64,
    pub deadline_ns: i64,
    pub verdict: Verdict,
}

/// One output record. Summaries are stored inline (not boxed) so that emitting
/// never allocates; records are passed to sinks by reference.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Record {
    Sample { sample: Sample, verdict: Verdict },
    Run(RunRecord),
    Summary(SummaryRecord),
    Missing(MissingRecord),
}

impl Record {
    #[inline]
    pub fn verdict(&self) -> &Verdict {
        match self {
            Record::Sample { verdict, .. } => verdict,
            Record::Run(r) => &r.verdict,
            Record::Summary(r) => &r.verdict,
            Record::Missing(r) => &r.verdict,
        }
    }
    #[inline]
    pub fn series(&self) -> u64 {
        match self {
            Record::Sample { sample, .. } => sample.series,
            Record::Run(r) => r.series,
            Record::Summary(r) => r.series,
            Record::Missing(r) => r.series,
        }
    }
    /// Samples this record accounts for: `1 + suppressed`, or 0 for `Missing`.
    #[inline]
    pub fn accounts_for(&self) -> u64 {
        match self {
            Record::Missing(_) => 0,
            r => 1 + r.verdict().suppressed as u64,
        }
    }
}

/// Where a sample went, reported through [`Sink::trace`] (for tests and
/// instrumentation; the default implementation ignores it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Emitted as its own `Sample` record (pass rung, kept at sample rung, or cap overflow).
    Emitted,
    /// Added to the series' pending run or summary.
    Pending,
    /// Dropped at the sample rung and counted in `held_suppressed`.
    Held,
}

/// Per-sample trace event: the sample's flags (including cold bits) and disposition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trace {
    pub series: u64,
    pub value: f64,
    pub flags: u16,
    pub disposition: Disposition,
}

/// Receiver of output records. Implementations should not allocate per record
/// if the caller needs the zero-allocation guarantee.
pub trait Sink {
    fn emit(&mut self, record: &Record);
    /// Called once per observed sample, after its flags are computed: after
    /// every record that does not account for it and before any record that does.
    #[inline]
    fn trace(&mut self, _t: &Trace) {}
}

impl Sink for Vec<Record> {
    #[inline]
    fn emit(&mut self, record: &Record) {
        self.push(*record);
    }
}

impl<S: Sink + ?Sized> Sink for &mut S {
    #[inline]
    fn emit(&mut self, record: &Record) {
        (**self).emit(record)
    }
    #[inline]
    fn trace(&mut self, t: &Trace) {
        (**self).trace(t)
    }
}

/// Wraps a closure as a [`Sink`].
pub struct FnSink<F>(pub F);

impl<F: FnMut(&Record)> Sink for FnSink<F> {
    #[inline]
    fn emit(&mut self, record: &Record) {
        (self.0)(record)
    }
}

/// Discards records, counting them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CountingSink {
    pub records: u64,
    pub accounted: u64,
}

impl Sink for CountingSink {
    #[inline]
    fn emit(&mut self, record: &Record) {
        self.records += 1;
        self.accounted += record.accounts_for();
    }
}
