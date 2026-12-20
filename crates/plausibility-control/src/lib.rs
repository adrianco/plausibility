//! `plausibility-control`: the control filter (ADR 13,
//! docs/spec/control-filter.md).
//!
//! - [`contract`]: control contracts (`schemas/control-contract.schema.json`)
//! - [`cron`]: cron schedules for time-varying blast radius (schema version 2)
//! - [`import`]: contracts from a Kubernetes HPA and an OpenSLO SLO
//! - [`nodepool`]: contracts from a Karpenter NodePool (ADR 22)
//! - [`signals`]: the observability filter's verdicts on the signals read
//! - [`effect`]: expected effects and whether they appeared
//! - [`filter`]: the ten STPA control-action hazard checks
//! - [`gate`]: ruVector's coherence gate (`mcp-gate`, `cognitum-gate-tilezero`,
//!   `cognitum-gate-kernel`) behind the `Gate` and `Evidence` traits
//! - [`proxy`]: the MCP proxy in front of an agent's tools
//! - [`rules`]: Prometheus absent() and drain rules from contracts and topology
//! - [`simrun`]: the simulator's controller actions through the filter

pub mod contract;
pub mod cron;
pub mod effect;
pub mod filter;
pub mod gate;
pub mod import;
pub mod nodepool;
pub mod proxy;
pub mod rules;
pub mod signals;
pub mod simrun;

pub use contract::Contract;
pub use filter::{Call, ControlFilter, FilterConfig};
pub use gate::{Evidence, Gate, KernelEvidence, McpGate};
