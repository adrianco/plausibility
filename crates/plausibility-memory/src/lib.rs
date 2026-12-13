//! `plausibility-memory`: the cold path of the plausibility filter
//! (docs/spec/cold-path.md, ADR 8, ADR 10).
//!
//! It consumes the hot path's output records in micro-batches plus the
//! declared topology and deploy events, runs cross-signal checks for
//! hazards 2 (zeroed), 4 (corrupted, redundant measures) and 9
//! (coordination), explains restart gaps, clusters near-duplicate
//! templates, and publishes threshold tables back to the hot path.
//!
//! Each ruVector crate sits behind a trait in [`traits`]: `ruvector-graph`
//! ([`topology`]), `prime-radiant` ([`coherence`]), `ruvector-perception`
//! ([`absence`]) and `ruvector-core` ([`cluster`]).

pub mod absence;
pub mod canary;
pub mod closed_loop;
pub mod cluster;
pub mod coherence;
pub mod cold;
pub mod context;
pub mod degradation;
pub mod drain;
pub mod drift;
pub mod feedback;
pub mod gate;
#[cfg(feature = "grpc")]
pub mod grpc;
#[cfg(feature = "inspect")]
pub mod inspect;
pub mod state;
pub mod stuck;
pub mod topology;
pub mod traits;

pub use closed_loop::{ClosedLoop, LoopOptions, LoopStats};
pub use cold::{ColdConfig, ColdPath};
