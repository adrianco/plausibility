# 10. ruVector as a cold-path dependency

Status: accepted · 10 December 2026

## Context

DESIGN.md's rule is reuse first: wherever ruVector has a component, use it. It also lists limits: most relevant crates are 0.1, none belong on the hot path, and source maturity was not reviewed. DESIGN.md open question: which components are stable enough to depend on today.

## Decision

- The hot path (`plausibility-core`, `go/core`) MUST NOT depend on ruVector.
- `plausibility-memory` and the control filter depend on ruVector through git dependencies pinned to a commit, starting at `36563ff` (24 November 2026). Upgrades are explicit commits that re-run the scored scenarios.
- Each ruVector crate is used behind a small trait in `plausibility-memory` (`Topology`, `Coherence`, `Absence`, `Forecast`, `Clusterer`, `Gate`), so a crate that does not work for telemetry can be replaced without touching callers. Replacements are recorded by amending this ADR.

**Build audit at `36563ff`** (`cargo check`, Rust 1.99.1, macOS arm64, 10 December 2026):

| Crate | Version | Builds | Use |
| --- | --- | --- | --- |
| `ruvector-graph` | 2.3.5 | yes | Control-structure and topology graph |
| `prime-radiant` | 0.1.0 | yes, standalone (excluded from workspace) | Cross-signal contradiction, hazards 2, 4, 9 |
| `ruvector-mincut` | 2.3.1 | yes | Locating the incoherent boundary |
| `ruvector-perception` | workspace | yes | Silent-neighbour and absence detection, hazard 2 |
| `ruvector-timesfm` | 2.2.4 | yes | Forecast bands for drift, hazard 10 (weights separate) |
| `neural-trader-coherence` | 0.1.0 | yes | Not used: it only compares a precomputed `cusum_score` with a threshold (`src/lib.rs:131`); replaced by `ruvector-cusum` (see amendment) |
| `cognitum-gate-kernel` | 0.1.1 | yes | Control filter gate |
| `cognitum-gate-tilezero` | 0.1.1 | yes | Gate tile fabric |
| `mcp-gate` | 0.1.0 | yes | MCP permit system (ruVector ADR-067) |
| `ruvector-core` | 2.5.2 | yes | HNSW search for near-duplicate clustering |
| `ruvector-cluster-rag` | workspace | yes | Template clusters |
| `ruvector-lsm-ann` | workspace | yes | Absorbing floods of new patterns |
| `ruvector-temporal-coherence` | 0.1.0 | yes | Recency gating of state memory |
| `ruvector-proof-gate` | 0.1.0 | yes | Evidence gate before promoting thresholds |
| `ruvector-sona` (`crates/sona`) | 0.2.5 | yes | Learning from operator feedback |
| `ruvector-server` | workspace | yes | Reference for serving |
| `rvf` | 0.1.0 | yes except `rvf-wasm` (wasm32 only) | Witness log of verdicts and actions |

Building is necessary, not sufficient: each crate is accepted for use only when the scenario that exercises it meets its detection target. Results are added to this table.

## Consequences

The cold path tracks a moving dependency safely. Two crates (`prime-radiant`, `rvf`) sit outside ruVector's workspace and must be referenced by path within the git dependency. Gaps go upstream (ADR 16).

## Amendment, 10 December 2026

The audit row for `neural-trader-coherence` was wrong: the crate holds no CUSUM implementation, only a threshold check on a score computed elsewhere (`crates/neural-trader-coherence/src/lib.rs:131` at `36563ff`). Drift detection comes from a new crate, `ruvector-cusum` (two-sided CUSUM, no dependencies), contributed as draft PR ruvnet/RuVector#1574 and used from the fork branch `adrianco/RuVector@plausibility/cusum` until merged. A mergeable quantile sketch with windowed summaries is contributed as ruvnet/RuVector#1575 (`ruvector-quantile-sketch`).

## Amendment, 10 December 2026 (M5 cold path)

`plausibility-memory` depends on `ruvector-graph`, `prime-radiant`, `ruvector-perception` and `ruvector-core` through git dependencies pinned to `36563ffdc72bccdfcc7560093b5bf740e5bcc9fe` (cargo finds `prime-radiant` in the repository although it is outside ruVector's workspace, so no path within the git dependency is needed). Default features are off for `ruvector-graph`, `prime-radiant` and `ruvector-core` (`memory-only`). Use, against the scored scenarios (5 seeds each, docs/spec/cold-path.md):

| Trait | Crate | Used as | Result |
| --- | --- | --- | --- |
| `Topology` | `ruvector-graph` | `GraphDB` property graph: series `measures` instance, instance `calls` instance | Accepted |
| `Coherence` | `prime-radiant` | `CoherenceEngine` with one-dimensional stalks and identity restriction maps, for hazards 2, 4 (cold part) and 9 | Accepted, with a workaround: `CoherenceEngine::update_node` deadlocks (it holds a `DashMap::get_mut` guard while `invalidate_edges_for_node` reads the same key, `src/coherence/engine.rs` lines 580 to 592 and 976 to 982). The wrapper removes and re-adds a changed node with its edges. Fix to go upstream (ADR 16). |
| `Absence` | `ruvector-perception` | `SequenceMonitor` (`stop -> gap -> resume`) to explain restart gaps | Accepted |
| (hazard 2) | `ruvector-perception` | `DeltaEngine` | **Not used.** Its channels are keyed by six fixed physical modalities (RF, vibration, acoustic, thermal, chemical, optical) and it reports one changed zone per window by min-cut; telemetry has open-ended metric kinds and needs a per-series verdict. Replaced by the `prime-radiant` residual check over the topology graph (zero reading, upstream or downstream traffic flowing, neighbour energy at least 0.5). |
| `Clusterer` | `ruvector-core` | `VectorDB` (flat, cosine) for template search | Accepted for search. `HashEmbedding` is a documented placeholder (bytes summed by position), so templates are embedded in `plausibility-memory` by feature hashing of word unigrams, bigrams and character trigrams. |
| | `ruvector-cluster`, `ruvector-cluster-rag` | | **Not used**: shard placement across nodes, and a batch k-means retrieval benchmark; neither clusters a template stream online. |

Detection with these crates (hot path alone in brackets): zeroed 20/25 (0/25; the five misses are one injection per seed on `payment.queue_depth`, which is always zero in the model, so zeroing it changes nothing), coordination 20/20 and 15/15 (0), corrupt, redundant-measure scenario, 25/25 (0/25).

## Amendment, 10 December 2026 (M6, hazard 10)

New dependencies, pinned like the others to `36563ff` except `ruvector-cusum`, which comes from the fork (`adrianco/RuVector`, branch `plausibility/cusum`, rev `c4532c01`) until ruvnet/RuVector#1574 is merged. New traits: `Gate`, `Drift`, `StateMemory`, `Feedback`. Results over 5 seeds are in docs/spec/cold-path.md.

| Trait | Crate | Used as | Result |
| --- | --- | --- | --- |
| `Drift` | `ruvector-cusum` | `Cusum::with_target` on gated baselines, `k = 1`, `h = 10`, winsorised input; `Alarm::onset` separates steps from drifts | Accepted: hazard 10 slow-leak 15/15, single-degradation 20/20 |
| `Gate` | `ruvector-proof-gate` | `HashChainGate` receipts for admitted baselines | Accepted as a witness log; it holds no evidence rule, so that rule is ours and runs first |
| `StateMemory` | `ruvector-core` (feature `hnsw`) and `ruvector-temporal-coherence` | `VectorDB` with `HnswConfig`; `DecayConfig::exponential` weighting of hits | Works, but adds no detection; off by default. Only the decay factor of `ruvector-temporal-coherence` is used: its searches are flat scans over its own store and its coherence graph is an O(n²) build. `ruvector-core`'s `hnsw` feature pulls `hnsw_rs` 0.3 from crates.io, because ruVector's workspace patch does not reach dependents |
| `Feedback` | `ruvector-sona`, `ruvector-graph` | `SonaEngine` trajectories (reward ±1); `GraphDB` edges `operator -[confirmed or dismissed]-> series` | Accepted for recording. `ruvector-sona` needs its default `serde-support` feature (`loops/coordinator.rs` uses `serde_json` unconditionally): a fix to go upstream (ADR 16) |
| (forecast) | `ruvector-timesfm` | | **Not used**: no TimesFM weights offline (ADR 14 amendment) |

Nothing is replaced: canaries are plain contract checks in `plausibility-memory` with no ruVector counterpart.

## Amendment, 10 December 2026 (M7, control filter)

New dependencies of `plausibility-control`, pinned to `36563ff`. Findings with source line references are in docs/spec/control-filter.md; the in-process measurement is in the ADR 13 amendment.

| Trait | Crate | Used as | Result |
| --- | --- | --- | --- |
| `Gate` (control) | `mcp-gate`, `cognitum-gate-tilezero` | `McpGateTools::permit_action` and `get_receipt` over a `TileZero` with default thresholds; the filter's evidence for a call is one tile's coherence through `collect_reports` | Accepted, with findings: `TileZero::decide` ignores the action context; the structural cut only decreases (not used); receipts use wall-clock time and a per-process key, so they are not reproducible, and `replay_decision` returns the stored decision |
| `Evidence` | `cognitum-gate-kernel` | One `TileState` per controller, witness observations per call | Accepted. Natively it needs its default `std` feature: without it the crate installs a 64 KB bump global allocator and a panic handler. Without `std` it compiles unchanged to WASM (ADR 13) |

Nothing is replaced. `mcp-gate` is an MCP server exposing the gate's own tools, not a proxy, so the MCP proxy in front of an agent's tools (`plausibility-control proxy`) is ours and calls `mcp-gate` in-process. Detection: control-hazards 50/50 and conflicting-action 10/10 over 5 seeds, no flagged verdicts on clean targets in any scenario (docs/spec/control-filter.md).

## Amendment, 10 December 2026 (M8, model filter)

`plausibility-model` adds one direct dependency, `ruvector-sona`, pinned to `36563ff` with its default features (the M6 finding still holds). `prime-radiant` and `ruvector-cusum` are reached through `plausibility-memory`'s wrappers, so the `update_node` workaround and the fork pin are shared. Two new traits in `plausibility-model/src/traits.rs`. Findings with source line references are in docs/spec/model-filter.md.

| Trait | Crate | Used as | Result |
| --- | --- | --- | --- |
| `Contradiction` | `prime-radiant` (`SheafCoherence`) | One expectation node (state 1) and one observation node (state `x`, the achieved change over the expected magnitude) per judged expectation, identity restriction maps; edge energy `(1 − x)²` decides mismatch (at least 0.25, or 0.5625 when learned); a controller's mean energy over the last hour is its contradiction score | Accepted: wrong-bottleneck detected on all ten seeds |
| (degradation) | `ruvector-cusum` (`CusumDrift`) | Per controller, upward CUSUM of prediction error against a declared prior (mean 0.25, sigma 0.25), `k = 1`, `h = 10`, winsorised at 3 sigma | Accepted on the scenario written for it (best case) |
| `EffectLearner` | `ruvector-sona` | One trajectory per action outcome (query: hashed code of controller, action and component; step: relative change of three candidate signals); `find_patterns` gives which signal moves and which way | Accepted for direction only. A pattern centroid is an L2-normalised blend of query and step, so it carries no magnitude; the magnitude is ours (half the median recorded change). Each `force_learn` re-clusters every stored trajectory and appends new patterns without removing old ones (`reasoning_bank.rs` `extract_patterns`), so patterns grow with learning cycles: candidate upstream fix (ADR 16). In the scored scenarios no undeclared action kind reaches three outcomes within one run, so learned effects are exercised only in `tests/learned.rs` |

Nothing is replaced.
