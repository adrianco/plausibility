//! Reference hot path of the plausibility filter.
//!
//! Implements `docs/spec/hot-path.md` (version 1): the hot-path checks, the
//! staleness timer and the four-rung spike ladder. No dependencies, `no_std`
//! with `alloc`; no I/O, no clock, and no allocation per sample after
//! construction (all tables are sized to the series cap up front).
#![no_std]
// The Kani harness macros stack many stub attributes.
#![cfg_attr(kani, recursion_limit = "256")]
#![forbid(unsafe_op_in_unsafe_fn)]

extern crate alloc;
#[cfg(any(test, loom))]
extern crate std;

mod config;
mod filter;
mod record;
mod shared;
mod sketch;
mod sync;
mod timer;
mod types;

#[cfg(kani)]
mod kani_proofs;

pub use config::{
    ConfigError, DEFAULT_MAX_SERIES, Kind, SeriesConfig, SeriesEntry, TableBuilder, ThresholdTable,
};
#[cfg(feature = "inspect")]
pub use filter::SeriesView;
pub use filter::{Filter, PublishError, Stats};
pub use record::{
    CountingSink, Disposition, FnSink, MissingRecord, Record, RunRecord, Sink, SummaryRecord, Trace,
};
pub use shared::{Shared, SharedTable};
pub use sketch::{MAX_BINS, Sketch, bin_index};
pub use sync::Arc;
pub use types::{Action, FORMAT_VERSION, Rung, Sample, Verdict, VerdictError, confidence, flags};
