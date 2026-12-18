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

Opened 10 December 2026:

- ruvnet/RuVector#1579: optional caller-supplied decision reasons (`DecisionReason {code, detail}`) on TileZero decisions and receipts and in `mcp-gate`, so a control filter can say which STPA control hazard caused a hold or deny. Reasons never change the decision (ruVector ADR-067); on `control-hazards`, seeds 1 to 5, allow/hold/deny stay 97/43/15 and every hold and deny carries `stpa.*` reasons.
- ruvnet/RuVector#1580: injectable signing key and clock for reproducible receipts. Two runs became byte-identical, as ruVector ADR-067's replay claim requires.
- ruvnet/RuVector#1581: `NgramHashEmbedding` in `ruvector-core`, a deterministic lexical `EmbeddingProvider` beside the `HashEmbedding` placeholder. On 16 templates, pair F1 0.914 against 0.818, and 18 clusters against 36 (16 true).

Follow-ups not yet opened: per-action evidence in TileZero `decide`, recomputing decisions on replay, online template mining (Drain), OTLP ingestion for `ruvector-server`, Go bindings, and the simulator as a ruVector benchmark example.

## Status, 12 December 2026

Upstream `main` has not moved since `36563ff` (24 November), so none of the eight drafts needed a rebase and all are mergeable against it. None has a review or comment. No CI has run on any of them: every workflow run is `action_required`, waiting for a maintainer to approve workflows from a first-time contributor. As a substitute, each PR's crates pass the upstream "Clippy + fmt" job locally (`cargo clippy -p <crate> --all-targets --no-deps -- -D warnings` and rustfmt). #1576 gained a rustfmt-only commit. Known overlaps: #1574 and #1575 both add workspace members (trivial `Cargo.toml`/`Cargo.lock` conflict); #1579, #1580, #1587 and #1588 all change `TileZero::decide`, so whichever merges first, the others need a manual rebase (each PR says so).

Opened as drafts on 12 December 2026:

- ruvnet/RuVector#1587: `replay` recomputes the decision from the receipt's recorded cut, shift pressure and e-value with the same function as `decide`, instead of returning the stored decision. The shift pressure is recorded in the receipt (omitted when zero, so existing hashes are unchanged); `ReplayResult` gains `original_decision` and `matched`.
- ruvnet/RuVector#1588: `decide_with_evidence(ctx, e)`, a per-action e-value multiplied into the gate's evidence for that decision only (1 is neutral; NaN, negative or infinite deny; recorded in and hashed by the receipt when not 1). `mcp-gate`'s `PermitActionRequest` gains an optional `evidence`. Moving onto it needs `evidence: None` (or the control filter's likelihood ratio, replacing the tile-coherence workaround) in `plausibility-control/src/gate.rs`.
- ruvnet/RuVector#1589: `ruvector-drain`, a new no_std, dependency-free crate for online log template mining with Drain3-compatible parameters, an LRU template cap, change reporting and match-without-learning. On the #1581 data set (16 templates, seed 42, 640 lines): 15 templates, pair F1 0.940, grouping accuracy 0.875 at the defaults; 16 templates, F1 1.000 at depth 5 (the embedding clustering of #1581 reaches F1 0.914). About 3.1 M lines/s on one core.

Not opened, with reasons:

- **OTLP ingestion for `ruvector-server`:** the server is a vector REST API with no embedder; useful ingestion needs upstream decisions (signals, protobuf dependencies, embedder). Better after #1581, starting with OTLP/HTTP JSON logs.
- **Go bindings:** ruVector has no C ABI for the crates used here; a C ABI crate, header generation, cgo and CI is too large for a good first slice. The Go processor already reaches the gate kernel through WASM under wazero.
- **Simulator as a benchmark example:** copying `plausibility-sim` would duplicate a large crate; #1574, #1575, #1581 and #1589 already benchmark against simulator output or templates.

Simulator evidence for #1587 and #1588 (added to their descriptions on 12 December 2026): `control-hazards`, seeds 1 to 5, plausibility at `37554ba` with a `[patch]` pointing the gate crates at each branch. The baseline at the pinned rev is now allow/hold/deny 98/42/15 (the 97/43/15 above was measured before the ADR 18 drain changes). #1587 gives 98/42/15 with all 155 verdicts identical; 155/155 receipts replay with a recomputed match, and two tampered receipts (witness e-value lowered on a permit; `token.decision` flipped on a defer) are detected as mismatches, where the pinned rev detects neither. #1588 gives 98/42/15 with identical verdicts both with `evidence: None` and with the control filter's likelihood ratio passed as evidence (tile coherence fixed at 1); the decisions equal the tile-coherence workaround by construction, but the evidence now lives in each decision's receipt (57 holds and denies record `action_e_value`) instead of in the reduced graph. Moving onto #1588 changes the `TileReport` and `PermitActionRequest` literals in `plausibility-control/src/gate.rs` and the note in control-filter.md that `decide` ignores the action context.

`ruvector-cusum` stays pinned to fork commit `c4532c0` (still the head of #1574); every other ruvnet crate stays at `36563ff`, which is upstream `main`.

## Status, 17 December 2026

Rechecked: all eleven drafts are still open with no review, and upstream `main` is still `36563ff`. Nothing to rebase. The OTLP-ingestion and Go-bindings follow-ups are still not opened, for the reasons above, and are listed as further work in STATUS.md.
