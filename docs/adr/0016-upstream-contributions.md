# 16. Contributing to ruVector

Status: accepted · 10 December 2026

## Context

DESIGN.md lists gaps in ruVector that are useful beyond this project. ruVector's README asks that capability claims come with an implementation and reproducible evidence.

## Decision

- Contributions are developed in a fork of `ruvnet/ruvector` under `adrianco`, one branch per contribution, based on the pinned commit and rebased before submission.
- Each is opened as a draft PR only after confirmation for that PR, with simulator evidence (scenario, seed, scores) in the description.
- Candidates, in order: CUSUM drift detection extracted to a shared crate; mergeable quantile sketch and windowed summaries; online log template mining (Drain); telemetry embedders implementing `EmbeddingProvider`; telemetry modalities for `ruvector-perception`; control contract and STPA hazard reasons in `cognitum-gate-kernel` and `mcp-gate`; OTLP ingestion for `ruvector-server`; C ABI and Go bindings; the simulator as a benchmark example.
- Until merged, `plausibility-memory` depends on the fork branch, pinned by commit.

## Consequences

Work useful to others lands where others can use it. Upstream review may change interfaces; the traits in ADR 10 absorb that.

## Amendment, 10 December 2026

Status: accepted. The fork exists at `adrianco/RuVector` (remote `fork` in the local ruVector checkout). Until the first released build there are no users to coordinate with, so the owner has given standing approval to push branches and open draft PRs as soon as each contribution is ready, without per-PR confirmation. The evidence requirement (scenario, seed, scores in the description) is unchanged. Per-PR confirmation returns at the first release. This also relaxes acceptance criteria 31 and 32 for the same period.

Opened as drafts on 10 December 2026: ruvnet/RuVector#1574 (`ruvector-cusum`; a new crate rather than an extraction, since `neural-trader-coherence` holds no CUSUM code) and ruvnet/RuVector#1575 (`ruvector-quantile-sketch`). Both were branched from upstream `main` at `36563ff`.

Opened 10 December 2026: ruvnet/RuVector#1576, a one-line fix for a deadlock in `prime-radiant`'s `CoherenceEngine::update_node` (a DashMap write guard held across a read of the same key), found by M5. Until it merges, `plausibility-memory` removes and re-adds nodes instead of updating them.

Opened 10 December 2026: ruvnet/RuVector#1577, `ruvector-sona` builds with `--no-default-features` (serde imports, derives and the coordinator's JSON state methods gated on `serde-support`; 12 compile errors before, none after; default-feature behaviour unchanged). It also notes a flaky upstream test, `trajectory::tests::test_builder`, which asserts a nonzero microsecond latency.

Opened 10 December 2026: ruvnet/RuVector#1578, a bound on `ruvector-sona`'s learned-pattern store. `ReasoningBank::extract_patterns` added up to `k_clusters` new patterns on every background cycle and nothing pruned them (`loops/background.rs:136`), so a long-running engine grew linearly: 8 000 patterns, 7 992 of them near-duplicates, after 1 000 `force_learn` cycles. A new `PatternConfig::max_patterns` (default 1 000) evicts the least recently accessed; behaviour below the bound is unchanged.
