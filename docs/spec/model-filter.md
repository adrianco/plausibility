# Model filter design (M8)

Version 1 · 10 December 2026 · crate `plausibility-model`

Non-normative design note for the model filter of ADR 15: what it reads, which checks it runs, which ruVector crates it uses, and how it is scored. Written before implementation; the results section is added after. Nothing here changes hot-path semantics: the model filter reads the observability filter's output records, the control filter's verdicts and the contracts, and writes its own verdict stream.

## Sources consulted (criterion 30)

The ruVector brain (`search_ruvnet`) was asked about `prime-radiant` (contradiction scoring with sheaf energy) and `ruvector-sona` (trajectories and learned patterns). For `prime-radiant` it returned `crates/prime-radiant/src/coherence/mod.rs` (the energy formula `E = Σ w_e |ρ_u(x_u) − ρ_v(x_v)|²`), ruVector ADR-CE-016 (sheaf energy as the contradiction score between a context and a response: "convert context and response to sheaf nodes, add edges for implications, compute energy") and ruflo's `pr_coherence_check` tool; coverage was marked thin. For `ruvector-sona` it returned ruVector ADR-088 and `docs/architecture/coherence-engine-ddd.md` (the `begin_trajectory`, `add_step`, `end_trajectory` cycle, patterns in a `ReasoningBank`). `ruvector-cusum` is the fork crate already used by M6. Each claim used below was checked in source at the pinned commits (`36563ff` for ruVector, `c4532c0` for the fork):

| Crate | Source relied on | Finding |
| --- | --- | --- |
| `prime-radiant` 0.1.0 | `crates/prime-radiant/src/coherence/engine.rs`: `add_node` (line 546), `update_node` (580), `remove_node` (597), `add_edge` (622), `compute_energy` (755), `invalidate_edges_for_node` (976 to 982) | Residual energy per edge and in total. `update_node` deadlocks (it holds a `DashMap::get_mut` guard on the node while `invalidate_edges_for_node` calls `nodes.get` on the same key; fix in ruvnet/RuVector#1576), so changed nodes are removed and re-added, through `plausibility-memory`'s `SheafCoherence` wrapper, which already does that. |
| `ruvector-sona` 0.2.5 (`crates/sona`) | `src/engine.rs`: `begin_trajectory` (46), `end_trajectory` (52), `force_learn` (107), `find_patterns` (127); `src/trajectory.rs`: `TrajectoryBuilder::add_step` (152); `src/reasoning_bank.rs`: `add_trajectory` (87), `compute_embedding` (108 to 148), `extract_patterns` (151), K-means++ initialisation (deterministic: first point, then farthest, lines 230 to 270), `find_similar` (349); `src/types.rs`: `LearnedPattern` (239), `similarity` (cosine, 352) | A trajectory's embedding is its query embedding plus the reward-weighted mean of its step activations, L2-normalised; patterns are K-means centroids of those embeddings with the members' mean quality. So a pattern holds *which* signals moved and in which direction, but not how far (normalisation). Clustering is deterministic. Each `force_learn` re-clusters every stored trajectory and adds new patterns without removing old ones. Needs its default `serde-support` feature (M6 finding). |
| `ruvector-cusum` 0.1.0 (fork `adrianco/RuVector`, branch `plausibility/cusum`) | `crates/ruvector-cusum/src/lib.rs`: `CusumConfig` (48), `Alarm` (90), `Cusum::with_target` (175), `update` (191: alarm when a sum is strictly above `h`) | The same detector as M6, used through `plausibility-memory`'s `CusumDrift` (winsorised input, `k = 1`, `h = 10`). |

## What is reused from M7

- `ControlFilter` runs unchanged on the same call stream, so `control.jsonl` from `plausibility-model` equals `plausibility-control`'s. The model filter reads each call's control verdict to know whether the call was allowed.
- `SignalStore` (`signals.rs`) for values and confidences; a new public `weighted_mean` (confidence-weighted, samples below a minimum confidence excluded) is added beside `mean`.
- The effect judgement (`EffectState`, baselines) moves from private code in `filter.rs` to a public module `effect.rs` (`ExpectedEffect`, `baseline`, `judge`) with the same arithmetic, and `ControlFilter::deployed` exposes the deployed versions it tracks. M7's results must not change: `control.jsonl` is compared before and after.
- The contract gains two optional fields: `controller.time_constant_s` and `controller.plan.max_changes` (schema updated). Contracts without them behave as before.

## Inputs

1. The simulator's truth `action` lines of real controllers (never `chaos`), as M7 does, with their params: a call may declare its own expected effect (`params.expected_effect`, as the AI agent and the operator do in the wrong-bottleneck and stale-runbook scenarios), `controller_version` and `plan_version`.
2. The observability filter's output records (hot and cold path), including event times for sample age.
3. The control filter's verdict for each call (allow, hold, deny).
4. Contracts, and plan revisions: a `configure` call by the deployer on target `controller.<id>` with `params.revision` (the prompt, runbook or configuration of controller `<id>` changed). The deployer's contract gains the `configure` action. (The new version is not passed as `plan_version`, which the control filter reads as the version the *caller* works from.)
5. Deploy and rollback calls (`version`, `to_version`) as the system-change events.

## Expected effects and prediction error

For each call the control filter **allows**, every expected effect is tracked: the contract action's `expected_effect`, the call's own declared one, and, when neither exists, a learned one (below). Each names a signal (filled from the target), zone, direction, magnitude (0.1 when a declaration omits it) and deadline.

- Baseline: confidence-weighted mean of the signal over the 60 s before the call, samples below confidence 192 excluded.
- Observation: the same over the last 30 s before the deadline.
- Achieved change `a` = relative change in the expected direction; normalised `x = clamp(a / magnitude, −1, 1)`.
- Fewer than three confident samples in either window: the effect is *unknown*, no error is recorded.
- Prediction error `e = 1 − x`, in `[0, 2]` (0: the effect appeared in full; 1: nothing moved; 2: it moved the other way).
- Superseded: a later executed call on the same target that `ends` the action, or acts in the opposite direction (by the contract's action directions), voids the expectation; it is dropped unjudged with a zero-flag verdict saying why. Without this, a conflict or an action stopped too soon (control hazards) would also be counted against the first controller's model.

## Contradiction across the graph (`prime-radiant`)

Each judged expectation is a pair of nodes in one `CoherenceEngine`: the expectation (state 1, the normalised expected change) and the observation of its signal at its place in the topology (state `x`), related by an edge with identity restriction maps, so the edge's energy is `(1 − x)²`. The graph holds every controller's live expectations against what their signals did. (Observation nodes are per expectation, not shared per signal: each expectation is measured against its own baseline, so two expectations about one signal have different observations.) A controller's contradiction score is the mean energy of its edges in the last hour. **Model mismatch** is raised when an expectation's edge energy is at least 0.25 (`x < 0.5`, under half the expected effect), or at least 0.5625 for a learned expectation (`x < 0.25`). Nodes older than one hour are removed.

## The eight model hazards

| Flag (bit) | Check | When |
| --- | --- | --- |
| `model_mismatch` (0) | Contradiction energy of an expectation at or above its threshold (above) | At the effect's deadline |
| `model_missing_inputs` (1) | A signal the contract reads, for a target its actions cover, has been absent (no record) or below its `min_confidence` (most records in the window) for 60 s; once per episode, re-armed after 60 s healthy. Also at a call, when a signal read for the call's target has no record for 120 s | Every 5 s; at calls |
| `model_missing_updates` (2) | The plan's `applies_to` pattern for the target's component does not match the version deployed since (deploy or rollback); raised when the outdated model is used, that is on the controller's calls on that component | At calls |
| `model_updates_too_rapid` (3) | A plan revision less than the controller's longest expected-effect deadline (default 300 s) after the previous revision: the effects of the old plan cannot have been seen | At the revision |
| `model_updates_infrequent` (4) | More than `plan.max_changes` system changes (distinct component and version deployed, or rolled back to) since the plan was last revised; checked only for contracts that declare it | At the change that crosses it |
| `model_updates_delayed` (5) | At a call, the newest event time among the signals read for the target is older than the controller's time constant (`time_constant_s`, default a quarter of its shortest expected-effect deadline, else 30 s) but younger than 120 s | At calls |
| `model_coordination` (6) | Calls on one target within 600 s from the same controller id with different controller or plan versions (a call that declares none has the contract's, or the latest revision's), or from controllers whose plans declare different `applies_to` patterns for the target's component | At calls |
| `model_degradation` (7) | Per controller, two-sided CUSUM (`k = 1`, `h = 10`, upward only, input winsorised at 3 sigma) of prediction errors against a declared prior of a calibrated controller (mean 0.25, sigma 0.25); learned expectations count half | At the effect's deadline |

Verdict targets: the call's target for checks at calls and effects; the signal's own `component.zone` for missing inputs found by the periodic check; `controller.<id>` for plan revisions (too rapid, infrequent).

## Learned expected effects (`ruvector-sona`)

Every allowed call's outcome is recorded once its horizon (its deadline, or 120 s) has passed, as a sona trajectory: query embedding a hashed one-hot of (controller, action, component kind) in 8 dimensions; one step whose activations are the relative changes (clamped to ±1) of the target's candidate signals (component `cpu_pct`, `latency_ms`, `throughput_rps`; for a zone target, the API's `latency_ms` and `throughput_rps`) in the other 8 dimensions; reward and quality the mean sample confidence. Only outcomes with all candidate windows confident are recorded.

For an allowed call with no declared effect, the filter runs sona's learning cycle if trajectories arrived since the last one, takes the pattern most similar to the call's query (`find_patterns`, cosine at least 0.5), and, if at least three outcomes of that key were recorded, reads the effect dimension with the largest weight as the expected signal and its sign as the direction. Since a pattern is normalised (above), the magnitude is half the median absolute change of that signal over the recorded outcomes of the key, at least 0.05; the deadline is 120 s. The expectation is marked `learned`, and has the lower-confidence thresholds above.

## Output (`model.jsonl`)

One record per call the control filter judged (flags may be 0) and per timer verdict (effect judged, missing-inputs episode, plan revision): `at_ns`, `controller`, `action`, `target`, `source` (`call` or `timer`), `flags` (8 bits above) and `hazards`, `reasons`, and when an effect was judged `expected` (signal, zone, direction, magnitude, deadline, origin `contract`, `call` or `learned`), `achieved`, `prediction_error`, `energy`; `contradiction` (the controller's mean energy) and `cusum` (its upper sum). Types in `crates/plausibility-corpus/src/model.rs`.

## Scoring

`score_model` in `plausibility-sim` (beside `score_control`). Model-path injections carry `params.target`; `wrong_bottleneck` is scored against `model_mismatch`, `stale_runbook` against `model_missing_updates`, and the six new hazards against their own flags. An injection is detected when a verdict for its target carries its flag between its start and its end plus 30 s. False positives: flagged verdicts on targets with no injection active, where "active" also counts a sensor injection on any series of the target's component and zone (a controller whose inputs are being faulted is not a clean case), over all such verdicts.

## Scenarios

`wrong-bottleneck` (mismatch) and `stale-runbook` (missing updates) exist. A new scenario, `model-hazards`, scripts the other six. **It was written from the check definitions above, so its detection numbers are best case**; the false-positive scenarios (`clean-run`, `messy-clean`, `zone-failure-retry-storm`, `control-hazards`) are the realism check.

## Limits

- Topology changes are not simulated beyond scaling, which is routine and not counted as a system change; only deploys and rollbacks are.
- Plan revisions reach the filter only as `configure` calls. A controller whose prompt or runbook changes outside a choke point is invisible to the too-rapid and infrequent checks.
- A controller's prediction error is only as good as its declared or learned expectations; a controller that declares nothing is checked by learned effects alone, with the lower-confidence thresholds.

## Results (hot and cold path upstream)

`plausibility-model assess --scenarios scenarios --names model-hazards,wrong-bottleneck,stale-runbook,clean-run,messy-clean,zone-failure-retry-storm,control-hazards,conflicting-action --seeds 1-5 --contracts contracts/sim`, then the same with `--seeds 6-10` on the same build, with nothing changed in between.

| Scenario | Model hazard | Seeds 1 to 5 | Seeds 6 to 10 | Worst time to detect (s) |
| --- | --- | --- | --- | --- |
| wrong-bottleneck | mismatch (criterion 26) | 5/5 | 5/5 | 120 (the declared deadline) |
| stale-runbook | missing updates | 5/5 | 5/5 | 0 (at the restart) |
| model-hazards * | missing inputs | 5/5 | 5/5 | 95 |
| model-hazards * | updates delayed | 5/5 | 5/5 | 120 (at the call) |
| model-hazards * | coordination | 5/5 | 5/5 | 150 (at the second replica's call) |
| model-hazards * | degradation | 5/5 | 4/5 | 1 500 |
| model-hazards * | updates too rapid | 5/5 | 5/5 | 60 |
| model-hazards * | updates infrequent | 5/5 | 5/5 | 0 |

\* Written from the check definitions above: best case.

The held-out degradation miss (seed 6): three of the twelve ineffective scale-outs still showed CPU falling 6 to 12 % within their deadline (diurnal load and noise at low utilisation), each pulling the CUSUM back, so it peaked at 7.5 against `h = 10`.

**False positives** (flagged verdicts on targets with no injection active, over all such verdicts):

| Scenario | Seeds 1 to 5 | Seeds 6 to 10 | What |
| --- | --- | --- | --- |
| clean-run | 0/0 | 0/0 | No controller actions: the call and effect checks never run, so clean-run says nothing about them. The periodic missing-inputs check did run (every 5 s over every signal each contract reads: 6 to 18 series per controller) and raised nothing, which is the only part clean-run tests |
| messy-clean | 0/60 | 0/60 | Deploys, scaling, restarts, clock skew: the main realism check for calls and effects |
| zone-failure-retry-storm | 5/90 | 5/89 | One per seed: the autoscaler's `api.a` throughput below its minimum confidence for 30 s after traffic is restored, because the cold path flags it (M5's flow disagreement until the 180 s relearn). True of the input, not labelled in truth |
| control-hazards | 11/96 | 10/95 | Per seed one autoscaler scale-out mismatch on `api.c` or `fraud.c` during zone c's payment failure (the retry storm's load outruns the scale-out: arguably a true mismatch the truth does not label) and one or two missing-inputs findings on `api.c` after that failure (cold path, as above) |
| conflicting-action, stale-runbook, wrong-bottleneck, model-hazards | 0 | 0 | |

Rerun on 12 December 2026, before and after ADR 19 (identical): zone-failure-retry-storm 0/85 and 0/84, control-hazards 5/90 and 5/90, messy-clean 0/60 and 0/60. The zone-failure false positives above were the cold path's flow flags after the restore, which planned-drain handling (ADR 18) now explains. Held-out incident scenarios: `docs/spec/incident-scenarios.md`.

Model flags on control injections' targets: `applied_too_long` 10/10 and `unsafe_action` 10/20 over the ten seeds (scripted actions with no effect in the model, and the delayed signal in `unsafe_low_confidence`).

**Learned effects.** 0 of 0 judged in the scored scenarios: each run starts with an empty learner, and no undeclared action kind recurs three times in one run (between 0 and 17 outcomes are recorded per run). The learned path is tested in `tests/learned.rs` (three scale-ins raise CPU 30 %, the fourth is expected to and does not: a learned `model_mismatch`). Persisting the learner across runs is the obvious next step.

**Tuning disclosure.** On seed 1 of the first version: (1) the degradation scenario scripted eight ineffective scale-outs, and the CUSUM peaked at 9.7; the scenario was lengthened to twelve, the detector unchanged. (2) Expectations of actions undone by a later opposite or ending action were being judged (conflicting-action, `stopped_too_soon`); supersession was added. (3) Plan revisions were passed as `plan_version`, which the control filter reads as the caller's version; renamed `revision`, and calls on `controller.<id>` are excluded from coordination. All three changes were made after seeing seed 1, so seeds 1 to 5 are not an independent measurement; seeds 6 to 10 are.
