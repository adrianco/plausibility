# Control filter design (M7)

Version 1 · 10 December 2026 · crate `plausibility-control`, schema `schemas/control-contract.schema.json`

Non-normative design note for the control filter of ADR 13: what it reads, which checks it runs, how it uses ruVector's coherence gate, and how it is scored. Nothing here changes hot-path semantics: the control filter only reads verdicts the observability filter already produces.

## Sources consulted (criterion 30)

The ruVector brain (`search_ruvnet`) was asked about `mcp-gate`, `cognitum-gate-tilezero` and `cognitum-gate-kernel` (permit, defer and deny, receipts, the MCP server, the WASM kernel API). It returned ruVector ADR-067 (`docs/adr/ADR-067-mcp-gate-permit-system.md`), `crates/ruvector-mincut/docs/adr/ADR-001-anytime-valid-coherence-gate.md`, the three crates' READMEs and `GROUND_TRUTH.md` (exports, dependencies, no stub markers). Each claim used below was then checked in source at the pinned commit `36563ff`:

| Crate | Source relied on | Finding |
| --- | --- | --- |
| `mcp-gate` 0.1.0 | `crates/mcp-gate/src/tools.rs` (`McpGateTools::new`, `list_tools`, `call_tool`, `permit_action`, `get_receipt`, `replay_decision`), `src/types.rs` (`PermitActionRequest`, `PermitActionResponse::{Permit, Defer, Deny}`, `WitnessInfo`, `GetReceiptResponse`), `src/server.rs` (`McpGateServer::run_stdio`: JSON-RPC 2.0, one message per line, `initialize`, `tools/list`, `tools/call`, protocol `2024-11-05`) | The MCP face of the gate. It is a server the agent calls, not a proxy in front of other tools: the proxy is ours, and calls `McpGateTools::permit_action` for every tool call it intercepts, then `get_receipt` for the hash-chained receipt. |
| `cognitum-gate-tilezero` 0.1.1 | `src/lib.rs` (`TileZero::new`, `collect_reports`, `decide` lines 174 to 241, `get_receipt`, `verify_chain_to`, `replay` lines 274 to 281), `src/supergraph.rs` (`ReducedGraph::update_coherence` lines 41 to 52, `update_from_fragment` lines 34 to 38), `src/decision.rs` (`GateThresholds::default`: `tau_deny` 0.01, `tau_permit` 100, `min_cut` 5), `src/permit.rs` (`PermitState::new`: Ed25519 key from `OsRng`), `src/receipt.rs` (`WitnessReceipt::hash`, `ReceiptLog`) | `decide` does **not read the `ActionContext`** beyond copying `action_id` into the token: the decision comes only from the reduced graph. The evidence it uses is `aggregated_e_value = mean(tile coherence) × 100`, set by `collect_reports`; permit needs e ≥ 100 (mean coherence 1), deny e < 0.01. The structural cut only ever decreases (`min` in `update_from_fragment`) and shift pressure has no public setter on `TileZero`. Receipts are hash-chained and signed, but `decide` stamps wall-clock time and the key is random per process, so receipts are not reproducible run to run; `replay` returns the stored decision rather than recomputing it. |
| `cognitum-gate-kernel` 0.1.1 | `src/lib.rs` (`TileState::new`, `ingest_delta`, `tick` lines 287 to 330, WASM exports `init_tile`, `ingest_delta(ptr, len)`, `tick(n, report_ptr)`, `reset_tile`, lines 510 to 662; 64 KB bump allocator for `no_std`), `src/delta.rs` (`Delta::observation`, `Observation`, `TYPE_WITNESS`), `src/evidence.rs` (`EvidenceAccumulator::process_observation`, `LOG_LR_WITNESS_POS` = log2 2, `LOG_LR_WITNESS_NEG` = log2 0.5, `LOG_E_VERY_STRONG` = log2 100), `src/report.rs` (`TileReport`, 64 bytes, `log_e_value` at a fixed offset) | A `no_std` tile with a fixed-point (log2 × 65536) e-value accumulator. Witness observations multiply the e-value by 2 or 0.5. With `default-features = false` it has no dependency but `libm`, which is what lets it build for `wasm32-unknown-unknown` (criterion 24). |

## Where each part comes from

| Need (DESIGN.md, ADR 13) | Provided by | Ours |
| --- | --- | --- |
| Permit, hold or deny with a signed, hash-chained receipt | `mcp-gate` `McpGateTools::permit_action` over a `TileZero` | Mapping permit, defer, deny to allow, hold, deny |
| Accumulated evidence per controller (anytime-valid) | `cognitum-gate-kernel` `TileState` (one tile per controller) | Which observations are fed |
| Contract, the ten control-hazard checks, signal confidence | nothing in ruVector | `contract.rs`, `checks.rs`, `signals.rs` |
| MCP proxy in front of an agent's tools | nothing: `mcp-gate` is a server, not a proxy | `proxy.rs` (JSON-RPC 2.0 over stdio, the same framing as `mcp-gate`'s server) |

The gate crates sit behind two traits in `src/gate.rs` (ADR 10): `Gate` (`decide(evidence, request) -> GateOutcome`) and `Evidence` (`observe(controller, clean) -> e-value`), so either can be replaced without touching the checks.

## Inputs

1. **Tool calls.** Each MCP `tools/call` the agent makes (in the simulator, each truth `action` line of a real controller, never the `chaos` injector) is mapped to a contract action by a tool map: tool name to action (fixed, or from an argument), target template (`{service}.{zone}`), amount argument, and optional trigger time and plan version. A call carries the controller's id (one proxy per agent) and may carry `controller_version` and `plan_version` (runbook, configuration or prompt).
2. **Signal verdicts.** The observability filter's output records (hot path and cold path, ADR 8): for each series the latest confidence and value, keyed by series name and zone. Only what is known at the call's time is used.
3. **Contracts.** One per controller, validated against the schema at load.

## The contract (schema version 1)

Fields, following ADR 13: `controller` (`id`, `kind` human, automated or AI, `version`, `plan` with `kind` runbook, configuration or prompt, `version`, and `applies_to`, the system versions the plan was written for); `signals` read (name, scope `target` or `global`, `min_confidence` 0 to 1); `actions` (`name`, `target` glob, `direction` up, down or none, `blast_radius` with `max_amount` and `max_fraction`, `readiness` with the actions on the target it must settle after and for how long, `useful_window_s` from the trigger, `max_repeats` per window, `max_duration_s` with the action that `ends` it, `conflicts_with`, `requires_prior` for runbook order, `expected_effect` with signal, direction, magnitude and deadline, and `exercise` with the date last exercised and the maximum age); `triggers` (a signal condition that expects an action within a deadline); `low_confidence` (`policy` hold, fallback or escalate, and `fallback_action`). Targets are `component.zone` or `zone.<zone>`; `{component}` and `{zone}` in signal names and targets are filled from the call's target.

Derived contracts: `import hpa` turns a Kubernetes `autoscaling/v2` HorizontalPodAutoscaler into an automated controller with `scale_out` and `scale_in` on the scale target, signals from its metrics, blast radius from its scaling policies, readiness from the stabilisation window and repeats from the policy period. `import openslo` turns an OpenSLO `SLO` (with optional `AlertPolicy`) into a trigger on the SLI's error ratio and an expected action for the operator or agent named in the import.

## Checks

Each check runs at the call (or, for timers, at a deadline) and sets one flag. Severity decides the gate's evidence for the call.

| Flag (bit) | Check | Severity |
| --- | --- | --- |
| `not_provided` (0) | A contract trigger held for its `for_s` and no expected action on the target arrived from `onset − 60 s` to `fire + within_s`. Emitted as a timer verdict at the deadline. | hold (escalate) |
| `unsafe_action` (1) | Amount above `blast_radius.max_amount`, or above `max_fraction` of the target's current `instances`; or a signal the contract reads for this target below `min_confidence` (the low-confidence policy then decides: `hold` and `escalate` hold, `fallback` denies and names the fallback). An action not in the contract is also unsafe. | deny for blast radius and undeclared actions; per policy for confidence |
| `action_too_early` (2) | An action listed in `readiness.after` happened on the same target less than `readiness.settle_s` ago. | hold |
| `action_too_late` (3) | The call names its trigger time and it is more than `useful_window_s` ago. | hold |
| `wrong_sequence` (4) | A `requires_prior` action on its target did not happen within `within_s` before the call. | hold |
| `stopped_too_soon` (5) | The call `ends` an earlier action whose expected effect has not appeared and whose deadline has not passed. The effect is judged over the last 30 s of confident samples (confidence at least 192 of 255) against the 60 s baseline before the action: *appeared* when their mean has moved by at least `magnitude` in `direction`, *not yet* or *absent* when it has not (three samples needed), *unknown* when the window holds too few confident samples. Only not yet and absent flag. | hold |
| `applied_too_long` (6) | More than `max_repeats.count` calls of the action on one target within `max_repeats.window_s`; or (timer) an action with `max_duration_s` not ended by then. | deny |
| `conflicting_action` (7) | Another controller's action on the same target, listed in `conflicts_with` or with the opposite `direction`, within `conflict_window_s`. | deny |
| `control_coordination` (8) | The call's controller or plan version differs from the contract's, or the target component's deployed version (from deploy calls the filter has seen) does not match the plan's `applies_to`. | hold |
| `control_degradation` (9) | The action's `exercise.last_exercised` is older than `max_age_days` and the filter has not seen it since; or the controller's accumulated evidence (kernel e-value) is below the gate's `tau_deny` (0.01). | hold |

## Gate evidence and decision

For each call the filter computes one coherence in [0, 1]: 1 with no flags and every read signal confident, 0.5 for a hold-severity finding, 0 for a deny-severity finding (minimum over findings). It is passed to `TileZero::collect_reports` as the coherence of a single tile, so the gate's e-value is `coherence × 100`: 100 permits, 50 defers, 0 denies, with the gate's default thresholds. One tile, not one per evidence source, because `ReducedGraph` averages tiles (one clean tile would lift a deny to a defer). No witness fragment is sent, because the structural cut never recovers once lowered. `McpGateTools::permit_action` then makes the decision and writes the receipt; `get_receipt` returns its hash and the previous receipt's hash. Permit, defer and deny map to allow, hold and deny.

The kernel tile per controller receives one witness observation per call (positive when the call had no flag, negative otherwise; positives are skipped once the e-value exceeds 100, so a long clean record cannot mask a run of bad calls). Its e-value is reported in each verdict and feeds the degradation check.

## Output (`control.jsonl`)

One record per call and per timer verdict: `at_ns`, `controller`, `action`, `target`, `source` (`call` or `timer`), `decision` (`allow`, `hold`, `deny`), `flags` (bit mask, bits above) and `hazards` (names), `reasons` (text per flag), `min_confidence` of the signals read, `coherence`, `controller_e_value`, and `receipt` (`sequence`, `gate` decision, `e_value`, `hash`, `previous_hash`). Receipt hashes and signatures depend on wall-clock time and a per-process key, so only the other fields are deterministic.

## Scoring

Control-path injections in truth (`params.target` names the target) are scored against `control.jsonl`: an injection is detected when a verdict for its target carries its hazard's flag between its start and its end plus 30 s; time to detect is from the start. False positives: verdicts with any flag whose target has no injection (any path) active at that time, over all such verdicts. The simulator does not change behaviour on a hold or deny (the filter runs on the recorded actions), so the action stream is the same with and without the filter.

## Limits

- The injectors were written from these check definitions, as with the hot path: detection numbers are best case; the false-positive scenarios are the realism check.
- Several checks depend on what the call declares (trigger time, plan version). A controller that declares nothing is checked only on blast radius, readiness, order, repeats, conflicts, confidence and exercise.

## Results (5 seeds, hot and cold path upstream)

`plausibility-control assess --scenarios scenarios --names <all 22> --seeds 1-5 --contracts contracts/sim`:

| Scenario | Hazard | Detected |
| --- | --- | --- |
| control-hazards | `unsafe_action` (blast radius and low confidence) | 10/10 |
| control-hazards | `action_too_early`, `action_too_late`, `wrong_sequence`, `stopped_too_soon`, `applied_too_long`, `control_coordination`, `control_degradation`, `not_provided` | 5/5 each |
| conflicting-action | `conflicting_action` | 10/10 |

Flagged verdicts on targets with no injection active: control-hazards 0/90, messy-clean 0/50, zone-failure-retry-storm 0/90, stale-runbook 0/5; clean-run and the other 16 scenarios have no controller actions (0/0), so they do not test false positives. Model-path injections whose target the control filter flagged: stale_runbook 5/5 (plan `applies_to` 3.* against deployed 4.0.0, and restart before drain), wrong_bottleneck 0/5 (needs the model filter, M8).

Tuning disclosure: the first full run flagged 8/90 clean verdicts in zone-failure-retry-storm (autoscaler `scale_in` as `stopped_too_soon`: after the zone's traffic was shifted, its CPU readings were zeroed or low-confidence and the whole-window mean hid the effect). The effect judgement was then changed to the three-valued one above (last 30 s, confident samples only, unknown does not flag). That change was made after seeing the result on a scenario that is also used for scoring, so 0/90 there is not an independent measurement.

## Held-out check (seeds 6 to 10), 10 December 2026

Run by the coordinator after merge, on seeds not used while tuning: `plausibility-control assess --scenarios scenarios --names control-hazards,conflicting-action,stale-runbook,wrong-bottleneck,zone-failure-retry-storm,messy-clean --seeds 6-10 --contracts contracts/sim`.

- Detection: 60 of 60 control-hazard injections (`conflicting_action` 10/10, `unsafe_action` 10/10, the other eight 5/5 each); `stale_runbook` 5/5; `wrong_bottleneck` 0/5 (M8).
- False positives on clean actions: `zone-failure-retry-storm` 1/90 (one `unsafe_action` hold on an `autoscaler/scale_out`, seed 7), against 0/90 on the tuning seeds; `messy-clean` 0/50, `control-hazards` 0/90, `stale-runbook` 0/5.
