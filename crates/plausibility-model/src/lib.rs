//! `plausibility-model`: the model filter (ADR 15,
//! docs/spec/model-filter.md).
//!
//! - [`filter`]: expected effects against observations, prediction error
//!   and its trend per controller, and the eight model-hazard checks
//! - [`contradiction`]: `prime-radiant` contradiction energy behind the
//!   [`traits::Contradiction`] trait
//! - [`learn`]: expected effects learned from `ruvector-sona` trajectories
//!   behind the [`traits::EffectLearner`] trait
//! - [`simrun`]: the control and model filters over a simulated run

pub mod contradiction;
pub mod filter;
pub mod learn;
pub mod simrun;
pub mod traits;

pub use filter::{ModelConfig, ModelFilter};
