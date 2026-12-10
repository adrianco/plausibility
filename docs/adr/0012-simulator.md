# 12. Simulator design

Status: accepted · 10 December 2026

## Context

The simulator produces testing, benchmarking and demo data, and the golden corpus. It must be deterministic from a seed across platforms and library upgrades, run faster than real time, and drive load high enough for every ladder rung.

## Decision

- Rust crate `plausibility-sim`, a discrete-event simulation over integer nanosecond time with a priority queue ordered by `(time, sequence)`.
- Its own PRNG (SplitMix64 seeding xoshiro256**) implemented in the crate, not the `rand` crate, so streams never change with a dependency upgrade. Noise distributions are derived from it with integer-safe code paths.
- Model system: customer load, API, fraud gateway, payment service, replicated across zones a, b, c, with an observability path (agent, gateway) and controllers (autoscaler, AI SRE agent, operator) that emit actions and declare control contracts. Diurnal load, retries and timeouts produce realistic correlated metrics, logs and traces.
- Each hazard has an injector applied to a signal selector for an interval. Every injection is written to the ground-truth log with its hazard, signals and interval.
- Scenarios are TOML files in `scenarios/`, naming seed, duration, load and injections.
- Outputs: the hot-path input stream (JSON Lines, ADR 4), OTLP over gRPC or file, ground truth (JSON Lines) and a score report.
- **Scoring:** a hazard injection counts as detected if a record for an affected signal carries the hazard's flag between injection start and injection end plus a grace period (default 3 × expected interval). False positives are flagged samples on signals with no active injection, divided by all samples. Time to detect is first flag minus injection start.
- **Topology (closes DESIGN.md open question 2 for version 1):** the simulator declares the topology it generates, which the cold path consumes as a declared dependency graph. Derivation from traces is a second source, compared against the declared graph in a scenario.

## Consequences

Golden corpus files are stable across machines and toolchain versions. The scorer's grace period and selector rules are part of the specification of detection, and changes to them are ADRs.
