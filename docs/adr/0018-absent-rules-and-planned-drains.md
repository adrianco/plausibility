# 18. Absent rules for declared signals, and planned drains

Status: accepted · 12 December 2026 · issue #1

## Context

The hot path flags `MISSING` for a series that was reporting and stopped. It cannot flag a series it has never seen: it holds no state before the first sample (ADR 7), and adding expected-series state would change the hot-path spec and the verdict wire format (ADR 2). Prometheus `absent()` covers that case, but each expected series has to be named in a rule, and `absent()` returns only the labels of its selector's equality matchers. The control contracts (ADR 13) already name the signals each controller reads, and the declared topology (the truth file's `series` records, ADR 12) names their zones.

Separately, a planned drain to zero had no announcement path. Deploys and restarts raise `stale_factor` and get their gaps explained (cold-path.md, "Restart gaps"). A drain did not:

- a single-service drain whose upstream still carries traffic matched the `ZEROED` rule;
- traffic moved between zones made flow measures disagree (`CORRUPT`) until the 180 s relearn;
- a component scaled to zero raised `MISSING`, then `INFREQUENT` once it came back.

A drain that is never restored was invisible. Finally, the Collector processor did not mark a `MISSING` series stale, so behind the Prometheus pull exporter the last value stayed exposed until `metric_expiration` (5 minutes) and `absent()` waited that long.

## Decision

1. **Rules are generated, not hand-written.** `plausibility-control rules` reads `contracts/` and the topology and writes `deploy/prometheus/rules/plausibility-absent.yml`. The rules are `PlausibilitySignalAbsent` (one per contracted signal and zone), `PlausibilityCanaryAbsent` (one per zone's canary), `PlausibilityFilterDown`, `PlausibilityDrainOverdue` and `PlausibilityDrainTooLong`.
   - Every selector carries `zone` as an equality matcher. The drain gauge is matched `on(zone)`, with `component` fixed by an equality matcher.
   - Metric names are matched by regular expression (dots as underscores, plus an optional unit suffix), because the exporter may append one.
   - The generator lives in `plausibility-control`, the crate that owns contracts. `deploy/check.sh` fails if the committed file differs from what the generator produces.
2. **A declared drain opens an expected-zero window in the cold path** (`drain.rs`). It is fed only by `TruthRecord::Action` through `Context` as `Ctx::Control` (`params` and `at_ns` added). This means a simulation can drive it with hand-written truth records. The action format is in cold-path.md, "Planned drains". Inside the window, plus a settling time after it:
   - the cold flags a drain causes (`ZEROED`, `COORDINATION`, flow `CORRUPT`) are not published;
   - each is written to `explanations.jsonl` as `explained`, with `cause_action`;
   - a `MISSING` gap of a drained series is explained the same way;
   - a component scaled to zero has its staleness tolerance raised up to the declared deadline;
   - zero counts read while drained are discarded at the restore.

   The drain explains flags rather than suppressing checks. Checks keep running and baselines are not reset. The hot path is untouched.
3. **The drain gauge is a cold-path metric.** `plausibility_drain_active{component,zone}` and `plausibility_drain_overdue{component,zone}` are exposed through `ColdPath::drain_gauges` and `drain_exposition` (Prometheus text format). A whole-zone drain sets the gauge of every component in the zone.
4. **A forgotten drain is an absence.** Each window runs a `ruvector-perception` `SequenceMonitor` for `drain -> restore`. Its deadline is `params.deadline_s`, defaulting to the contracts' 7200 s `shift_traffic` `max_duration_s`. When the restore is overdue, the overdue gauge goes to 1, a `drain`/`overdue` record is written to `explanations.jsonl`, and the generated rule alerts.
5. **The processor emits staleness markers on `MISSING`** (`stale_markers`, default on). For each verdict-attribute combination recently exported in place (up to 4), it writes a `NoRecordedValue` point on the original metric with the same resource, scope and attributes. The Prometheus exporter then drops the series at once.
6. **The simulator can script drains** (`[[drain]]`: whole zone or one service, optional `scale_to_zero`, optional restore and deadline).
   - A drained service's upstream sends its traffic to the same service in the other zones, one step later.
   - A planned drain pauses scale-in of what it drains.
   - A component scaled to zero stops reporting 15 s after the announcement and is retired.
   - Without `[[drain]]` the simulator's output is byte-identical (the golden corpus passes).
7. **The zeroed-neighbour rule stays as coded.** Neighbours come from the same zone, not other zones, because a zone whose traffic was shifted away reads zero everywhere, rightly. cold-path.md is corrected to match.

## Consequences

- Never-seen signals are caught outside the hot path, with no spec change. The cost is a rules file to regenerate when contracts or topology change, which `check.sh` enforces.
- Planned drains raise no unexplained cold flags. On `planned-drain`, 5 seeds, the false-positive samples drop from 4 693 without the drain policy to 133, none of them `ZEROED`, `COORDINATION` or `MISSING` (the rest are hazard 10 value drift and one flow transient). `zone-failure-retry-storm` also benefits, because its AI SRE `shift_traffic` is a declared drain too: from 316 to 50.
- During a drain, and for about 200 s after its open and its restore (a flow relearn plus two rate windows), cold `CORRUPT` is not raised on the other zones' series. A real redundant-measure corruption that starts then is missed. `ZEROED` and `COORDINATION` on the drained target are not raised until 30 s after the restore.
- A drain that is declared but not carried out (the service keeps serving) hides real cold flags on its target until its deadline. The overdue alert then fires.
- Only in-place points get staleness markers. Synthesized run and summary points still expire with `metric_expiration`.
- The promtool tests check the rules against simulated series, not a live Collector, because the absent rules need a minute of wall time and the cold path has no live exporter in the Collector yet. A live end-to-end check waits for the Go cold-path client (STATUS.md next steps).

## Amendment, 12 December 2026

The basic simulation's planned-drain case (ADR 17, case 12) showed that a drain also trips the hot path: the step from normal traffic to zero, and back, exceeds the series' absolute `max_step`, so each drained series got two hot `CORRUPT` records that no cold-path window can explain. While a declared drain explains a series, the cold path now publishes `max_step = +inf` for it (`ColdPath::drain_step`), lifting only the step check; range bounds stay. Case 12 now raises nothing.
