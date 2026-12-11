# 15. Model filter

Status: accepted · 10 December 2026

## Context

A controller's process model cannot be read directly. DESIGN.md proposes proxies: expected effect versus observed, missing inputs, and version and update-rate checks.

## Decision

- `plausibility-model` tracks, for each action the control filter allows, the expected effect from the contract (signal, direction, magnitude, deadline) and the observed change in that signal, using verdict-weighted values (low-confidence samples excluded).
- Prediction error per controller is accumulated and its trend tested with the same CUSUM as ADR 14. `prime-radiant` scores the contradiction between a controller's declared expectations and observations across the graph.
- The eight model hazards in DESIGN.md map to checks on: prediction error (mismatch, degradation), contract signals' confidence (missing inputs), deploy and topology events against contract version (missing updates, infrequent), contract version change rate against effect deadlines (too rapid), controller's last-read sample age against its time constant (delayed), and differing versions among controllers of one target (coordination).
- Expected effects not declared in a contract are learned from action and outcome pairs (`ruvector-sona` trajectories), and marked learned so their confidence is lower.
- A human controller's model is represented, for version 1, by the runbook and dashboard declared in their contract (closes that open question for version 1).

## Consequences

The model filter depends on the control filter's action stream and the contracts. The wrong-bottleneck scenario is its acceptance test.

## Amendment, 10 December 2026 (M8 results)

Built as decided, in `plausibility-model` (docs/spec/model-filter.md, with the crates and findings in the ADR 10 amendment). Changes to the decision:

- **Declared effects come from calls as well as contracts.** An AI agent or operator states the effect it expects when it acts (`params.expected_effect`); that is the expectation the wrong-bottleneck scenario contradicts. The contract's own effect for the same action (fraud CPU down) did appear, so a contract-only filter would have passed it.
- **Contradiction is per expectation.** Each judged expectation and its observation are two nodes in `prime-radiant`; the edge energy `(1 − x)²` (x = achieved change over expected magnitude) decides mismatch at 0.25, or 0.5625 for a learned expectation. A controller's mean energy over the last hour is reported as its contradiction score.
- **Degradation** is `ruvector-cusum` (k = 1, h = 10, as ADR 14) on prediction error against a declared prior (mean 0.25, sigma 0.25): about six consecutive misses alarm.
- **Superseded actions are not judged.** A later action that ends or reverses an earlier one on its target voids its expectation; otherwise control hazards (conflicts, stopping too soon) are counted again as the first controller's model errors.
- **Contract additions:** optional `controller.time_constant_s` (delayed) and `controller.plan.max_changes` (infrequent; checked only where declared). Plan revisions reach the filter as a deployer `configure` action on `controller.<id>` with `params.revision`.
- **Learned effects** (`ruvector-sona`) give the signal and direction; the magnitude is ours. None was used in the scored scenarios (too few repeats of an undeclared action within one run); tested separately.

Results (detail in the spec): wrong-bottleneck 10/10 over seeds 1 to 10 (criterion 26); stale-runbook 10/10; on `model-hazards`, written from the check definitions (best case), 5/5 per hazard on seeds 1 to 5 and 5/5 on seeds 6 to 10 except degradation 4/5. False positives on clean targets, seeds 1 to 5 and 6 to 10: messy-clean 0/60 and 0/60, zone-failure-retry-storm 5/90 and 5/89, control-hazards 11/96 and 10/95; clean-run has no controller actions and so tests only the periodic missing-inputs check (0 findings).
