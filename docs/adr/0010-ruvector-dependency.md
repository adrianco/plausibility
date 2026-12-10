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
