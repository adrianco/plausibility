//! Deterministic telemetry simulator for the plausibility filter (ADR 12).
//!
//! A discrete-event simulation on integer nanosecond time of a payment system
//! (customer load -> API -> fraud gateway -> payment service, in zones a, b
//! and c) with an observability path (per-zone agent, gateway) and
//! controllers (autoscaler, AI SRE agent, operator). Scenario files script
//! sensor-hazard injections, system faults and control/model hazards; every
//! one is recorded in the ground truth.
//!
//! Outputs follow `docs/spec/formats.md`: `input.jsonl` (the hot-path input
//! stream, in arrival order, threshold table first) and `truth.jsonl`.
//! [`score::score`] compares a filter's `output.jsonl` with the truth.
//!
//! Determinism: one in-crate PRNG (SplitMix64 seeding xoshiro256**), derived
//! sub-streams per purpose, a `(time, insertion)`-ordered event queue, and
//! only correctly rounded float operations (no platform libm).

pub mod catalog;
pub mod cluster;
pub mod detmath;
pub mod engine;
#[cfg(feature = "grpc")]
pub mod grpc;
pub mod hash;
pub mod model;
pub mod oracle;
pub mod otlp;
pub mod rng;
pub mod scenario;
pub mod score;
pub mod sim;

pub use scenario::Scenario;
pub use sim::{RunStats, run};
