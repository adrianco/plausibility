# 14. State memory, canaries and operator feedback

Status: accepted · 10 December 2026 · amended 16 December 2026 (canary rules, see ADR 19)

## Context

Hazard 10 (degradation over time) is the least automatable by inference. DESIGN.md open question: how are windows of metrics embedded for state memory, and is that worth doing before simpler baselines are exhausted.

## Decision

In order of reliance:

1. **Canaries.** The simulator (and, in deployment, a small emitter) injects synthetic series with known values and schedule. The cold path checks every canary for value, lag, interval and order; any failure raises `DEGRADATION` on the path it travelled. This catches path degradation without a learned model.
2. **Baselines and drift.** Per series, the cold path tracks lag, interval and hazard-rate baselines with a two-sided CUSUM (`ruvector-cusum`, contributed upstream per ADR 16; see the amendment to ADR 10) and `ruvector-timesfm` forecast bands where weights are available. Drift beyond threshold raises `DEGRADATION`. Updated thresholds pass `ruvector-proof-gate` (minimum evidence) before they are published to the hot path.
3. **State memory.** Windows of multi-signal state are embedded with a deterministic feature embedder (per-signal normalised quantiles and hazard counts), not a text model, stored in `ruvector-core` HNSW with `ruvector-temporal-coherence` gating, and compared with labelled healthy and incident states. This closes the open question: simple features first, learned embeddings only if a scenario shows the need.
4. **Operator feedback.** Confirm and dismiss actions on flags are recorded as trajectories for `ruvector-sona` and as causal edges, and adjust per-series penalties within bounded limits.

## Consequences

Hazard 10 detection does not depend on an unproven embedding. The cost is a canary emitter that must be deployed alongside real sources.

## Amendment, 10 December 2026

CUSUM source corrected: `neural-trader-coherence` has no CUSUM to extract, so `ruvector-cusum` (ruvnet/RuVector#1574) was written instead. Its evidence on simulator lag, slow-leak against clean-run, seeds 1 to 5: with k = 1 and h = 10, 160 of 160 injected series detected, median delay 129 to 145 s, 3 false alarms in the slow-leak runs and 1 in the clean runs. The textbook k = 0.5, h = 5 detects all of them but with thousands of per-sample false alarms, so M6 starts from k = 1, h = 10.

## Amendment, 10 December 2026 (M6 results)

Built as decided, in `plausibility-memory` (docs/spec/cold-path.md, "Hazard 10"). Changes to the decision:

- **Forecast bands.** `ruvector-timesfm` is not used: it needs converted TimesFM 1.0 200M weights (`Forecaster::load`, a `safetensors` file), and none are available offline. CUSUM baselines alone meet the target (slow-leak 15/15, single-degradation 20/20, 5 seeds). Revisit if weights are vendored and a scenario shows a seasonal drift CUSUM misses.
- **Proof gate.** `ruvector-proof-gate` is a witness log (hash-chained write receipts), not an evidence check. The minimum-evidence rule is ours: at least 20 observations, finite positive sigma, and the means of the thirds of the learning window within one sigma. Only a baseline that passes it gets a receipt, and only a baseline with a receipt is used.
- **Drift is drift.** CUSUM alarms whose shift began within 6 observations (or after 5 observations beyond 2.5 sigma) are steps; the baseline is relearned rather than flagged. Deploy restarts relearn a series' baselines and control actions relearn the value baselines of the components they touch.
- **Canary paths.** Delivery failures (lost, lag, interval, order, silence) count against the canary's path; a wrong value flags only the canary.
- **State memory** was built (HNSW in `ruvector-core`, recency weighting from `ruvector-temporal-coherence`) and adds no detection beyond canaries and drift while adding false positives (slow-leak 68 to 1 064 over 5 seeds). It is off by default. This answers DESIGN.md's open question for now: simple baselines are not exhausted.
- **Feedback** moves a series' CUSUM decision interval within `[h/2, 2h]` from a bounded count of confirmations and dismissals; `ruvector-sona` and the causal graph record them but do not yet set the penalty.

## Amendment, 16 December 2026

Canary gap and path-hold rules changed after the incident scenarios: a gap is reported once, and a path hold is armed only by a new failure and ends after 3 clean deliveries. See ADR 19 (amendments of 16 and 17 December 2026) and docs/spec/cold-path.md.
