//! Development visualisation for the plausibility filter (ADR 11,
//! DESIGN.md "Visualisation").
//!
//! A small server that streams verdicts, ground truth and filter health to
//! the static app in `viz/` over WebSocket, live (simulator and
//! `plausibility-core` in-process) or from a recorded run, and exports a
//! recorded run as one self-contained HTML page.

pub mod convert;
pub mod engine;
pub mod export;
pub mod protocol;
pub mod run;
pub mod server;

pub use engine::Engine;
pub use run::{Run, RunData};
